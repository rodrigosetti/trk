use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use trk_core::import_plan::{self, Inventory};
use trk_core::model::ActorId;
use trk_core::{Code, Error, Result, import_snapshot};

use super::{
    Capture, Project, Review, archive, config, digest, inspect, invalid, journal, save,
    show_snapshot,
};
use crate::env::{Env, Location, tracker_home};
use crate::render::Out;
use crate::{Global, ImportCmd};

pub(super) fn read(path: &Path) -> Result<Value> {
    serde_json::from_reader(std::io::BufReader::new(File::open(path)?)).map_err(Into::into)
}

pub(super) struct Plan {
    pub dir: PathBuf,
    pub home: PathBuf,
    pub data: Value,
    pub id: String,
}

impl Plan {
    pub(super) fn build(&self) -> PathBuf {
        self.dir.join("build")
    }
    pub(super) fn sources(&self) -> Result<&[Value]> {
        super::array(&self.data, "sources")
    }
    pub(super) fn outcome(&self, status: &str) -> Out {
        let report = json!({"status":status, "plan":self.dir.join("plan.json"), "destination":self.home,
            "build":self.build(), "mappings":self.dir.join("mappings.json")});
        Out::Text(
            format!(
                "Import {status}: {}\nReview {}",
                self.home.display(),
                self.dir.display()
            ),
            report,
        )
    }

    fn refresh(&self, capture: &mut Capture) -> Result<Review> {
        let sources = self
            .sources()?
            .iter()
            .map(|p| serde_json::from_value(p["database"].clone()))
            .collect::<serde_json::Result<Vec<PathBuf>>>()?;
        let binaries: Vec<PathBuf> = serde_json::from_value(self.data["legacy_binaries"].clone())?;
        let publication = self.data["publication_review"]["path"]
            .as_str()
            .map(Path::new);
        let review = inspect(&sources, &self.dir, &binaries, publication, capture, false)
            .map_err(|e| invalid(format!("cannot reproduce reviewed inputs: {e}")))?;
        if review.report != self.data {
            return Err(
                invalid("input drift or modified review; do not activate this candidate")
                    .with_detail("blockers", review.report["blockers"].clone())
                    .with_hint(
                        "quiesce all participants and run `trk import plan` into a new directory",
                    ),
            );
        }
        Ok(review)
    }

    fn build_report(&self, review: &Review, dir: &Path, create: bool) -> Result<Value> {
        let mut artifacts = std::collections::BTreeMap::new();
        let mut record = |name: String| -> Result<()> {
            let path = dir.join(&name);
            if !path.symlink_metadata()?.is_file() {
                return Err(invalid("candidate artifacts must be regular files"));
            }
            if create {
                File::open(&path)?.sync_all()?;
            }
            artifacts.insert(name, archive::hash(&path)?);
            Ok(())
        };
        for source in self.sources()? {
            let token = super::text(source, "token")?;
            record(format!("{token}.sqlite"))?;
            if source["status"] != "new" {
                continue;
            }
            let root = Path::new(super::text(source, "root")?);
            let name = format!("{token}.toml");
            let path = dir.join(&name);
            if let Some(text) = config::conversion(&self.home, root, &source["configuration"])? {
                let manifest = root.join(super::DIR_NAME).join("config.toml");
                let key = manifest
                    .to_str()
                    .ok_or_else(|| invalid("import manifest path must be UTF-8"))?;
                if self
                    .sources()?
                    .iter()
                    .chain([&self.data["destination"]])
                    .any(|other| {
                        other["token"] != source["token"]
                            && !other["configuration"]["files"][key].is_null()
                    })
                {
                    return Err(invalid(format!(
                        "shared manifest {}; reconcile its consumers before conversion",
                        manifest.display()
                    )));
                }
                if create {
                    fs::write(&path, text.as_bytes())?;
                }
                if fs::read(&path)? != text.as_bytes() {
                    return Err(invalid(
                        "staged configuration differs from the reviewed conversion",
                    ));
                }
                record(name)?;
            } else if path.try_exists()? {
                return Err(invalid("unexpected staged configuration"));
            }
        }
        record("destination.sqlite".into())?;
        record("candidate.sqlite".into())?;
        for ext in ["-wal", "-shm", "-journal"] {
            if dir.join(format!("candidate.sqlite{ext}")).try_exists()? {
                return Err(invalid("candidate has unexpected SQLite companions"));
            }
        }
        archive::verify(dir, &review.files)?;
        Ok(
            json!({"plan":self.id, "sha256":artifacts, "archive_digest":self.data["archive_digest"],
            "imports":review.translation.status}),
        )
    }

    fn apply(&self) -> Result<Out> {
        let stage = tempfile::Builder::new()
            .prefix(".building-")
            .tempdir_in(&self.dir)?;
        let dir = stage.path();
        let mut capture = Capture {
            backup: Some(dir.to_owned()),
            ..Default::default()
        };
        let review = self.refresh(&mut capture)?;
        if review
            .translation
            .status
            .values()
            .all(|s| *s == "already_imported")
        {
            return Ok(self.outcome("already_imported"));
        }
        archive::write(dir, &review.files)?;
        let path = dir.join("candidate.sqlite");
        fs::copy(dir.join("destination.sqlite"), &path)?;
        let mut candidate = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        candidate.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA trusted_schema=ON;",
        )?;
        let sources = review
            .projects
            .iter()
            .map(Project::source)
            .collect::<Vec<_>>();
        import_plan::apply(&mut candidate, &sources, &review.translation)?;
        candidate.close().map_err(|(_, e)| e)?;
        let report = self.build_report(&review, dir, true)?;
        save(&dir.join("report.json"), &report)?;
        File::open(dir)?.sync_all()?;
        fs::rename(dir, self.build())?;
        File::open(&self.dir)?.sync_all()?;
        Ok(self.outcome("applied"))
    }

    fn verify(&self, capture: &mut Capture) -> Result<Value> {
        let review = self.refresh(capture)?;
        let dir = self.build();
        let report = self.build_report(&review, &dir, false)?;
        if read(&dir.join("report.json"))? != report {
            return Err(invalid(
                "candidate or archive differs from the completed build",
            ));
        }
        let snapshot = import_snapshot::inspect(
            &dir.join("candidate.sqlite"),
            false,
            &self.dir,
            None,
            show_snapshot::copy,
        )?;
        let inventory = Inventory::inspect(&snapshot.conn)?;
        if !snapshot.blockers.is_empty() || !inventory.blockers.is_empty() {
            return Err(
                invalid("candidate failed integrity, history or ownership checks")
                    .with_detail("storage", json!(snapshot.blockers))
                    .with_detail("inventory", json!(inventory.blockers)),
            );
        }
        let sources = review
            .projects
            .iter()
            .map(Project::source)
            .collect::<Vec<_>>();
        import_plan::verify(
            &snapshot.conn,
            &review.destination.conn,
            &sources,
            &review.translation,
        )?;
        Ok(json!({"build":report,"fingerprint":snapshot.fingerprint,"inventory":inventory}))
    }
}

fn human(g: &Global) -> Result<()> {
    let installation;
    let actor = if let Some(actor) = g.actor.as_deref() {
        actor
    } else {
        // During interrupted retirement trk.db can legitimately be absent.
        let home = tracker_home()?;
        installation = Env::at(
            Location {
                root: home.dir.clone(),
                home,
                git: None,
                project_git: None,
            },
            g,
        )?;
        installation.actor()?
    };
    if std::env::var_os("TRK_RUN_ID").is_some()
        || std::env::var_os("TRK_AUTHORITY_GENERATION").is_some()
        || std::env::var("TRK_ACTOR")
            .is_ok_and(|id| !matches!(ActorId::parse(&id), Ok(ActorId::Human { .. })))
        || !matches!(ActorId::parse(actor)?, ActorId::Human { .. })
    {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human outside a managed session can operate import cutover or recovery",
        ));
    }
    Ok(())
}

pub(in crate::commands) fn run(g: &Global, cmd: &ImportCmd, path: &Path) -> Result<Out> {
    let path = path.canonicalize()?;
    if !path.ends_with("plan.json") {
        return Err(invalid("select the reviewed plan.json"));
    }
    let dir = super::parent(&path)?.to_owned();
    let lock = File::open(&dir)?;
    lock.try_lock()
        .map_err(|_| Error::new(Code::Busy, "review directory is busy"))?;
    let home = tracker_home()?.dir;
    let data = read(&path)?;
    if data["format"] != 1
        || data["status"] != "review"
        || data["destination"]["home"] != json!(home)
        || data["sources"].as_array().is_none_or(Vec::is_empty)
        || data["blockers"] != json!([])
        || read(&dir.join("mappings.json"))? != data["mappings"]
    {
        return Err(invalid(
            "inspection_only, modified or wrong-destination plan; resolve blockers and refresh the review",
        ));
    }
    let plan = Plan {
        id: digest(&data)?,
        data,
        dir,
        home,
    };
    if matches!(
        cmd,
        ImportCmd::Activate { .. } | ImportCmd::Rollback { .. } | ImportCmd::Keep { .. }
    ) {
        human(g)?;
    }
    if matches!(cmd, ImportCmd::Rollback { .. } | ImportCmd::Keep { .. }) {
        return journal::recover(&plan, matches!(cmd, ImportCmd::Keep { .. }));
    }
    if journal::completed(&plan)? {
        return Ok(plan.outcome("already_imported"));
    }
    if !plan.build().try_exists()? {
        if matches!(cmd, ImportCmd::Apply { .. }) {
            return plan.apply();
        }
        return Err(invalid(
            "no completed candidate; run `trk import apply` first",
        ));
    }
    let activate = matches!(cmd, ImportCmd::Activate { .. });
    let mut capture = Capture {
        exclusive: activate,
        ..Default::default()
    };
    let verified = plan.verify(&mut capture)?;
    let receipt = plan.dir.join("verified.json");
    if activate {
        if !receipt.try_exists()? || read(&receipt)? != verified {
            return Err(invalid(
                "run `trk import verify` on this exact candidate before activation",
            ));
        }
        journal::activate(&plan, &verified, &capture)
    } else if matches!(cmd, ImportCmd::Verify { .. }) {
        journal::atomic(&receipt, &verified)?;
        Ok(plan.outcome("verified"))
    } else {
        Ok(plan.outcome("applied"))
    }
}
