//! Reconstruct the review from the exact inputs at every offline boundary.
//! Never open an input through Store or probe a launcher for liveness.
mod archive;
mod candidate;
mod config;
mod journal;
mod publication_review;
mod runtime;

pub(super) use candidate::run;
pub(crate) use journal::guard;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_core::error::bad_args;
use trk_core::import_plan::{Inventory, Source, Translation, translate};
use trk_core::import_snapshot::{self, Snapshot};
use trk_core::repository::Checkout;
use trk_core::{Code, Error, Result};

use super::show_snapshot;
use crate::env::{DB_NAME, DIR_NAME, installed_home};
use crate::render::Out;

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Code::InvalidState, message)
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| invalid(format!("missing import path parent: {}", path.display())))
}

fn file_name(path: &Path) -> Result<&std::ffi::OsStr> {
    path.file_name()
        .ok_or_else(|| invalid(format!("missing import file name: {}", path.display())))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| invalid(format!("expected string for import field '{key}'")))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(format!("expected array for import field '{key}'")))
}

#[derive(Default)]
struct Capture {
    backup: Option<PathBuf>,
    exclusive: bool,
    locks: Vec<show_snapshot::Exclusive>,
    originals: BTreeMap<PathBuf, String>,
}

impl Capture {
    fn inspect(&mut self, path: &Path, name: &str, output: &Path) -> Result<Snapshot> {
        let backup = self
            .backup
            .as_ref()
            .map(|dir| dir.join(format!("{name}.sqlite")));
        import_snapshot::inspect(
            path,
            name != "destination",
            output,
            backup.as_deref(),
            |from, to| {
                if self.exclusive {
                    let lock = show_snapshot::Exclusive::acquire(from)?;
                    lock.copy_to(from, to)?;
                    self.locks.push(lock);
                    self.originals.insert(from.to_owned(), archive::hash(to)?);
                    Ok(())
                } else {
                    show_snapshot::copy(from, to)
                }
            },
        )
    }
}

struct Review {
    report: Value,
    destination: Snapshot,
    projects: Vec<Project>,
    translation: Translation,
    files: archive::Files,
}

struct Input {
    database: PathBuf,
    root: PathBuf,
    archive: bool,
    token: String,
}

impl Input {
    fn project(path: &Path) -> Result<Self> {
        let selected = path
            .canonicalize()
            .map_err(|e| bad_args(format!("cannot resolve source {}: {e}", path.display())))?;
        let database = if selected.is_file() {
            selected
        } else if selected.ends_with(DIR_NAME) || selected.join(DB_NAME).is_file() {
            selected.join(DB_NAME)
        } else {
            selected.join(DIR_NAME).join(DB_NAME)
        };
        if !database.ends_with(DB_NAME) || !database.is_file() {
            return Err(bad_args(format!(
                "no project trk.db at {}; a configuration-only .trk is not an import source",
                path.display()
            )));
        }
        let dir = parent(&database)?;
        let archive = !dir.ends_with(DIR_NAME);
        let root = if archive { dir } else { parent(dir)? }.to_owned();
        let database = database.canonicalize()?;
        if root.to_str().is_none() || database.to_str().is_none() {
            return Err(bad_args("import paths must be UTF-8"));
        }
        let token = identity(&database)?;
        Ok(Self {
            database,
            root,
            archive,
            token,
        })
    }
}

// Project databases have no installation UUID. Bind the physical file (not
// the mutable bytes or its basename), and independently bind content, root
// and append-only history so replacement and copying require reconciliation.
fn identity(db: &Path) -> Result<String> {
    let m = db.metadata()?;
    let birth = m
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    let hash = Sha256::digest(format!("{}:{}:{birth:?}", m.dev(), m.ino()));
    Ok(format!(
        "src-{}",
        data_encoding::HEXLOWER.encode(&hash[..12])
    ))
}

struct Project {
    input: Input,
    snapshot: Snapshot,
    source_inputs: String,
    checkout: Option<Checkout>,
    report: Value,
}

impl Project {
    fn inspect(
        input: Input,
        home: &Path,
        output: &Path,
        capture: &mut Capture,
        blockers: &mut Vec<String>,
        publications: &mut publication_review::Entries,
    ) -> Result<Self> {
        let snapshot = capture.inspect(&input.database, &input.token, output)?;
        let inventory = Inventory::inspect(&snapshot.conn)?;
        let mut problems = Vec::new();
        let root = &input.root;
        let checkout = if input.archive {
            None
        } else {
            Checkout::discover(root).ok()
        };
        let association = if let Some(repo) = &checkout {
            if root != Path::new(&repo.primary_root) {
                problems.push(format!(
                    "review nested project directory, catalog and routes relative to {}",
                    repo.primary_root
                ));
            }
            "checkout"
        } else if input.archive
            || root.join(".git").symlink_metadata().is_ok()
            || !inventory.worktrees.is_empty()
        {
            if !inventory.active_types.is_empty() {
                problems.push("missing checkout: map operational work to a verified checkout or review conversion".into());
            }
            "missing_checkout"
        } else {
            "non_git"
        };
        let configuration = if input.archive {
            if !inventory.active_types.is_empty() {
                problems.push("supply the original project configuration for active work".into());
            }
            json!({"status":"detached database; no project catalog"})
        } else {
            config::review(
                home,
                root,
                checkout.as_ref().map(|r| Path::new(&r.primary_root)),
                &inventory.active_types,
                &mut problems,
            )
        };
        let files = if input.archive {
            Value::Null
        } else {
            runtime::inventory(
                &root.join(DIR_NAME),
                &snapshot.conn,
                checkout.as_ref(),
                publications,
                &mut problems,
            )?
        };
        let source_inputs = digest(&json!([configuration["source"], files, checkout]))?;
        let report = json!({
            "token": input.token, "root":root, "database":input.database, "version":snapshot.version,
            "fingerprint":snapshot.fingerprint, "source_inputs":source_inputs, "association":association, "checkout":checkout,
            "inventory":inventory, "configuration":configuration, "files":files,
        });
        for problem in snapshot
            .blockers
            .iter()
            .chain(&inventory.blockers)
            .chain(&problems)
        {
            blockers.push(format!("{}: {problem}", input.token));
        }
        Ok(Self {
            input,
            snapshot,
            source_inputs,
            checkout,
            report,
        })
    }

    fn source(&self) -> Source<'_> {
        Source {
            token: &self.input.token,
            root: &self.input.root,
            db: &self.snapshot.conn,
            fingerprint: &self.snapshot.fingerprint,
            inputs: &self.source_inputs,
            checkout: self.checkout.as_ref(),
        }
    }
}

fn digest(value: &Value) -> Result<String> {
    Ok(format!(
        "sha256:{}",
        data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(value)?))
    ))
}

fn save(path: &Path, value: &Value) -> Result<()> {
    let file = File::create_new(path)?;
    let mut writer = std::io::BufWriter::new(&file);
    serde_json::to_writer_pretty(&mut writer, value)?;
    std::io::Write::flush(&mut writer)?;
    file.sync_all()?;
    Ok(())
}

pub(super) fn plan(
    sources: &[PathBuf],
    output: &Path,
    binaries: &[PathBuf],
    publication_review: Option<&Path>,
) -> Result<Out> {
    let output = std::path::absolute(output)?;
    let name = output
        .file_name()
        .ok_or_else(|| bad_args("--output requires a new review directory"))?;
    let output = parent(&output)?.canonicalize()?.join(name);
    let publication_review = publication_review
        .map(|path| -> Result<_> {
            let path = std::path::absolute(path)?;
            let name = path
                .file_name()
                .ok_or_else(|| bad_args("select a publication review file"))?;
            Ok(parent(&path)?.canonicalize()?.join(name))
        })
        .transpose()?;
    let Review { report, .. } = inspect(
        sources,
        &output,
        binaries,
        publication_review.as_deref(),
        &mut Capture::default(),
        true,
    )?;
    let plan_path = output.join("plan.json");
    save(&output.join("mappings.json"), &report["mappings"])?;
    save(&plan_path, &report)?;
    let mut summary = format!(
        "Import {}: {}\nReview {}",
        text(&report, "status")?,
        text(&report["destination"], "database")?,
        plan_path.display()
    );
    for source in array(&report, "sources")? {
        let _ = write!(
            summary,
            "\n{}: {} ({})",
            text(source, "token")?,
            text(source, "database")?,
            text(source, "status")?
        );
    }
    for problem in array(&report, "blockers")? {
        let problem = problem
            .as_str()
            .ok_or_else(|| invalid("invalid import blocker"))?;
        let _ = write!(summary, "\nBlocked: {problem}");
    }
    Ok(Out::Text(summary, report))
}

fn inspect(
    sources: &[PathBuf],
    output: &Path,
    binaries: &[PathBuf],
    publication_review: Option<&Path>,
    capture: &mut Capture,
    create: bool,
) -> Result<Review> {
    let home = installed_home()?;
    let destination = home.db.canonicalize()?;
    let mut inputs = BTreeMap::new();
    let mut blockers = Vec::new();
    let (publication_input, mut publications) = publication_review::load(publication_review)?;
    if destination != home.db {
        blockers.push("destination database must not be a symlink".to_owned());
    }
    let mut protected = vec![home.dir.clone(), parent(&destination)?.to_owned()];
    let dest_identity = identity(&destination)?;
    for path in sources {
        let input = Input::project(path)?;
        if input.token == dest_identity {
            return Err(bad_args("the destination cannot also be an import source"));
        }
        if !input.archive && input.database != input.root.join(DIR_NAME).join(DB_NAME) {
            blockers.push("project database must not be a symlink".to_owned());
        }
        protected.push(parent(&input.database)?.to_owned());
        if !input.archive {
            protected.push(input.root.join(DIR_NAME).canonicalize()?);
        }
        if let Some(previous) = inputs.insert(input.token.clone(), input) {
            blockers.push(format!(
                "duplicate source: {} and {} name the same database",
                path.display(),
                previous.database.display()
            ));
        }
    }
    if protected.iter().any(|dir| output.starts_with(dir)) || output.to_str().is_none() {
        return Err(bad_args(
            "choose a new UTF-8 review directory outside all tracker directories",
        ));
    }
    if create {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(output)
            .map_err(|e| {
                bad_args(format!(
                    "--output must be a new directory: {}: {e}",
                    output.display()
                ))
            })?;
    }
    let dest = capture.inspect(&destination, "destination", output)?;
    let inventory = Inventory::inspect(&dest.conn)?;
    for problem in dest.blockers.iter().chain(&inventory.blockers) {
        blockers.push(format!("destination: {problem}"));
    }
    let mut dest_report = json!({
        "home":home.dir, "database":destination, "identity":dest_identity, "version":dest.version, "fingerprint":dest.fingerprint,
        "contains_work": (["issue","event","epic","import_source"].iter().any(|key| inventory.counts[*key]>0)),
        "inventory":inventory,"configuration":config::destination(&home.dir,&dest.conn,&mut blockers),
        "files":runtime::inventory(&home.dir,&dest.conn,None,&mut BTreeMap::new(),&mut blockers)?,
    });
    dest_report["input_fingerprint"] = digest(&dest_report)?.into();
    let mut projects = Vec::new();
    let mut reports = Vec::new();
    let mut checkouts = BTreeMap::new();
    let mut workers = BTreeMap::new();
    for worker in &inventory.workers {
        workers.insert(worker.clone(), "destination".to_string());
    }
    for (token, input) in inputs {
        let path = input.database.clone();
        let mut entries = publications.remove(&token).unwrap_or_default();
        let inspected = Project::inspect(
            input,
            &home.dir,
            output,
            capture,
            &mut blockers,
            &mut entries,
        );
        for wait in entries.keys() {
            blockers.push(format!(
                "{token}: publication review does not name an unresolved operation: {wait}"
            ));
        }
        match inspected {
            Ok(project) => {
                if let Some(repo) = &project.checkout
                    && let Some(other) = checkouts.insert(repo.git_identity.clone(), token.clone())
                {
                    blockers.push(format!("{token} and {other} share checkout {}; reconcile roots, catalogs, working directories and routes",repo.primary_root));
                }
                for worker in array(&project.report["inventory"], "workers")? {
                    let name = worker
                        .as_str()
                        .ok_or_else(|| invalid("invalid worker name in import inventory"))?;
                    if let Some(other) = workers.insert(name.to_owned(), token.clone()) {
                        blockers.push(format!(
                            "{token}: worker name conflict with {other}: {name}"
                        ));
                    }
                }
                projects.push(project);
            }
            Err(error) => {
                blockers.push(format!(
                    "{token}: {error}; {}",
                    error
                        .hint()
                        .unwrap_or("preserve the source and inspect with a compatible tool")
                ));
                reports.push(json!({"token":token,"database":path,"status":"unsupported","error":error.to_json()}));
            }
        }
    }
    for (token, entries) in publications {
        for wait in entries.keys() {
            blockers.push(format!(
                "{token}: publication review does not match a selected source: {wait}"
            ));
        }
    }
    let mut translation = translate(
        &dest.conn,
        &projects.iter().map(Project::source).collect::<Vec<_>>(),
    )?;
    blockers.append(&mut translation.blockers);
    for project in &mut projects {
        let mut report = std::mem::take(&mut project.report);
        let token = &project.input.token;
        config::check_epics(
            &report["configuration"],
            &json!(translation.mappings[token].get("epic")),
            &mut blockers,
        );
        report["input_fingerprint"] = digest(&report)?.into();
        report["status"] = translation.status[token].into();
        report["repository_id"] = json!(
            translation.mappings[token]
                .get("repository")
                .and_then(|m| m.values().next())
        );
        reports.push(report);
    }
    let binaries = binaries
        .iter()
        .map(|p| p.canonicalize())
        .collect::<std::io::Result<Vec<_>>>()?;
    let mut files = archive::inventory(&dest_report, &reports, &binaries, &mut blockers)?;
    if let Some(path) = publication_review {
        archive::review_file(&mut files, path, &publication_input, &mut blockers)?;
    }
    let status = if blockers.is_empty() {
        "review"
    } else {
        "inspection_only"
    };
    let archive_digest = digest(&serde_json::to_value(&files)?)?;
    let mut report = json!({
        "format":1,"status":status,"destination":dest_report,"sources":reports,
        "legacy_binaries": binaries, "archive_digest":archive_digest,
        "blockers":blockers,"decisions":translation.decisions,"dependencies":translation.dependencies,
        "references":translation.references,"mappings":translation.mappings,
        "ambiguous_issues":translation.ambiguous_issues,
        "actions":["Quiesce and recheck all input fingerprints; archive databases, configuration, workspaces and evidence separately",
                   "Build a separate candidate from the destination; import only new namespaces and rebuild search and readiness",
                   "Preserve original event and receipt bytes; never replay handlers or restore process ownership, locks or enabled automation",
                   "Review configuration changes in place; retire only runtime databases after verified human cutover"],
    });
    if publication_review.is_some() {
        report["publication_review"] = publication_input;
    }
    Ok(Review {
        report,
        destination: dest,
        projects,
        translation,
        files,
    })
}
