//! Resolving the environment: the project's `.trk/` directory, the acting
//! actor, and opening the store.
//!
//! Everything trk keeps lives in `<project root>/.trk/`, created by
//! `trk install`:
//!
//! ```text
//! .trk/trk.db                         the database
//! .trk/config.toml agents/ prompts/ types/
//! .trk/worktrees/<id>/                `trk run` worktrees (configurable)
//! .trk/sessions/<uuid>/  .trk/checks/ session files and condition logs
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

use trk_core::config::{ConfigDir, UserConfig, parse_duration};
use trk_core::error::{Code, Error, Result};
use trk_core::{Store, StoreOpts};

use crate::Global;
use crate::schema2::Schema2;

pub const DIR_NAME: &str = ".trk";
pub const DB_NAME: &str = "trk.db";

pub struct Env {
    /// The project root: the directory that contains `.trk/`.
    pub root: PathBuf,
    /// `<root>/.trk`.
    pub dir: PathBuf,
    pub db: PathBuf,
    pub config: ConfigDir,
    pub user: UserConfig,
    pub schema2: Option<Schema2>,
    pub actor: Option<String>,
    /// The git checkout of the working directory, if any.
    pub git: Option<GitInfo>,
    /// The repository containing the project root, independent of the cwd.
    pub project_git: Option<GitInfo>,
}

#[derive(Debug, Clone)]
pub struct GitInfo {
    /// The checkout the working directory is in (possibly a linked worktree).
    pub toplevel: PathBuf,
    /// The repository's primary checkout, shared by all its worktrees.
    pub primary: PathBuf,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

fn canonical(p: impl AsRef<Path>) -> PathBuf {
    let p = p.as_ref();
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

pub fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The checkout of `dir` and the primary checkout of its repository. The
/// primary checkout is the first entry of `git worktree list`; -z avoids
/// quoting paths that contain spaces or newlines.
pub fn git_info(dir: &Path) -> Option<GitInfo> {
    let toplevel = canonical(git(dir, &["rev-parse", "--show-toplevel"])?);
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
        .ok()?;
    let primary = out
        .status
        .success()
        .then(|| {
            let first = out.stdout.split(|b| *b == 0).next()?;
            let root = first.strip_prefix(b"worktree ")?;
            Some(canonical(String::from_utf8_lossy(root).into_owned()))
        })
        .flatten()
        .unwrap_or_else(|| toplevel.clone());
    Some(GitInfo { toplevel, primary })
}

/// Metadata-only lookup for commands that must never start subprocesses.
fn git_info_readonly(dir: &Path) -> Option<GitInfo> {
    let toplevel = dir.ancestors().find(|path| path.join(".git").exists())?;
    let marker = toplevel.join(".git");
    let gitdir = if marker.is_dir() {
        marker
    } else {
        let contents = std::fs::read_to_string(marker).ok()?;
        toplevel.join(contents.trim().strip_prefix("gitdir: ")?)
    };
    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .ok()
        .map(|path| canonical(gitdir.join(path.trim())));
    let primary = common
        .as_ref()
        .filter(|path| path.file_name().is_some_and(|name| name == ".git"))
        .and_then(|path| path.parent())
        .unwrap_or(toplevel);
    Some(GitInfo {
        toplevel: canonical(toplevel),
        primary: canonical(primary),
    })
}

/// Detect the landing branch from the repository's primary checkout.
pub fn detect_base(primary: &Path) -> String {
    git(
        primary,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    )
    .and_then(|r| r.strip_prefix("refs/remotes/origin/").map(String::from))
    .or_else(|| git(primary, &["symbolic-ref", "--quiet", "--short", "HEAD"]))
    .unwrap_or_else(|| "main".into())
}

/// `<git common dir>/info/exclude` for the repository at `dir`.
fn exclude_file(dir: &Path) -> Option<PathBuf> {
    let common = git(dir, &["rev-parse", "--git-common-dir"])?;
    let common = if Path::new(&common).is_absolute() {
        PathBuf::from(common)
    } else {
        dir.join(common)
    };
    Some(common.join("info/exclude"))
}

/// Exclude a root-anchored pattern relative to `dir`, shared by all worktrees.
pub fn git_exclude(dir: &Path, pattern: &str) -> Result<()> {
    use std::fs::{self, File, OpenOptions};
    use std::io::{ErrorKind, Write};

    let Some(ex) = exclude_file(dir) else {
        return Ok(());
    };
    let prefix = git(dir, &["rev-parse", "--show-prefix"])
        .ok_or_else(|| std::io::Error::other("could not resolve Git exclude prefix"))?;
    let pattern = format!("/{prefix}{}", pattern.trim_start_matches('/'));
    let parent = ex.parent().expect("Git exclude parent");
    fs::create_dir_all(parent)?;
    // Keep a separate, permanent inode: exclude itself is replaced on publication.
    // All worktrees resolve this lock in their shared Git common directory.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(parent.join("exclude.trk.lock"))?;
    lock.lock()?;
    let mut current = match fs::read(&ex) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if current
        .split(|byte| *byte == b'\n')
        .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == pattern.as_bytes())
    {
        return Ok(());
    }
    if !current.is_empty() && !current.ends_with(b"\n") {
        current.push(b'\n');
    }
    current.extend_from_slice(pattern.as_bytes());
    current.push(b'\n');
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    match fs::metadata(&ex) {
        Ok(metadata) => file.as_file().set_permissions(metadata.permissions())?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    file.write_all(&current)?;
    file.as_file().sync_all()?;
    file.persist(&ex).map_err(|error| error.error)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
#[path = "env/git_exclude_tests.rs"]
mod git_exclude_tests;

/// Where the project's `.trk/` is, or would be installed.
pub struct Location {
    pub root: PathBuf,
    pub dir: PathBuf,
    pub git: Option<GitInfo>,
}

impl Location {
    /// `--dir` / `TRK_DIR` when given. Otherwise the nearest ancestor with
    /// `.trk/trk.db` within this checkout, then the corresponding ancestors
    /// in the primary checkout, then the primary root (or cwd outside git).
    pub fn find(g: &Global) -> Location {
        Self::find_with(g, git_info)
    }

    fn find_with(g: &Global, lookup: fn(&Path) -> Option<GitInfo>) -> Location {
        let cwd = canonical(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let git = lookup(&cwd);
        if let Some(dir) = &g.dir {
            let dir = if dir.is_absolute() {
                dir.clone()
            } else {
                cwd.join(dir)
            };
            let root = dir.parent().map(Path::to_path_buf).unwrap_or(cwd);
            return Location { root, dir, git };
        }
        let root = cwd
            .ancestors()
            .take_while(|a| git.as_ref().is_none_or(|g| a.starts_with(&g.toplevel)))
            .find(|a| a.join(DIR_NAME).join(DB_NAME).is_file())
            .map(Path::to_path_buf)
            .or_else(|| {
                let g = git.as_ref()?;
                if g.toplevel == g.primary {
                    return None;
                }
                let mirrored = g.primary.join(cwd.strip_prefix(&g.toplevel).ok()?);
                mirrored
                    .ancestors()
                    .take_while(|a| a.starts_with(&g.primary))
                    .find(|a| a.join(DIR_NAME).join(DB_NAME).is_file())
                    .map(Path::to_path_buf)
            })
            .or_else(|| git.as_ref().map(|g| g.primary.clone()))
            .unwrap_or(cwd);
        Location {
            dir: root.join(DIR_NAME),
            root,
            git,
        }
    }

    pub fn db(&self) -> PathBuf {
        self.dir.join(DB_NAME)
    }

    pub fn installed(&self) -> bool {
        self.db().is_file() && self.dir.join("config.toml").is_file()
    }

    pub fn not_installed(&self) -> Error {
        Error::new(
            Code::NotInstalled,
            format!("trk is not installed in {}", self.root.display()),
        )
        .with_hint("run `trk install` in the project's root directory")
    }
}

impl Env {
    /// The environment of an installed project. Fails with `not_installed`
    /// when there is no `.trk/` with a database and a config.
    pub fn new(g: &Global) -> Result<Env> {
        let loc = Location::find(g);
        if !loc.installed() {
            return Err(loc.not_installed());
        }
        Env::at(loc, g)
    }

    pub fn new_readonly(g: &Global) -> Result<Env> {
        let loc = Location::find_with(g, git_info_readonly);
        if !loc.installed() {
            return Err(loc.not_installed());
        }
        let config = ConfigDir::new(&loc.dir);
        Self::with_config_using(loc, g, config, git_info_readonly)
    }

    pub fn at(loc: Location, g: &Global) -> Result<Env> {
        let config = ConfigDir::new(&loc.dir);
        Self::with_config(loc, g, config)
    }

    /// Resolve explicitly selected configuration layers, without changing the
    /// process-wide user directory (also useful to isolated consumers).
    pub fn with_config(loc: Location, g: &Global, config: ConfigDir) -> Result<Env> {
        Self::with_config_using(loc, g, config, git_info)
    }

    fn with_config_using(
        loc: Location,
        g: &Global,
        config: ConfigDir,
        lookup: fn(&Path) -> Option<GitInfo>,
    ) -> Result<Env> {
        let schema2 = Schema2::load(&config)?;
        let user = match &schema2 {
            Some(schema2) => schema2.user_config()?,
            None => config.user_config()?,
        };
        let actor = match &g.actor {
            Some(a) => Some(a.clone()),
            None => user.user.email.as_ref().map(|e| format!("human:{e}")),
        };
        Ok(Env {
            project_git: lookup(&loc.root),
            db: loc.db(),
            root: loc.root,
            dir: loc.dir,
            config,
            user,
            schema2,
            actor,
            git: loc.git,
        })
    }

    pub fn actor(&self) -> Result<&str> {
        self.actor.as_deref().ok_or_else(|| {
            Error::new(Code::BadArgs, "no acting actor").with_hint(
                "set [user] email in .trk/config.toml, TRK_ACTOR, or pass --as human:<email>",
            )
        })
    }

    pub fn agent_lease(&self) -> Result<jiff::SignedDuration> {
        parse_duration(&self.user.claims.agent_lease)
    }

    pub fn store_opts(&self) -> Result<StoreOpts> {
        Ok(StoreOpts {
            run_authority: std::env::var("TRK_RUN_ID")
                .ok()
                .filter(|id| !id.is_empty())
                .map(|run_id| -> Result<_> {
                    let generation = std::env::var("TRK_AUTHORITY_GENERATION")
                        .ok()
                        .filter(|value| !value.is_empty())
                        .map(|value| {
                            value.parse::<i64>().map_err(|_| {
                                trk_core::error::bad_args(
                                    "TRK_AUTHORITY_GENERATION must be an integer",
                                )
                            })
                        })
                        .transpose()?;
                    Ok(trk_core::run::RunAuthority { run_id, generation })
                })
                .transpose()?,
            now: std::env::var("TRK_NOW").ok().and_then(|s| s.parse().ok()),
            agent_lease: self.agent_lease()?,
            check_interval: parse_duration(&self.user.check.interval)?,
            max_wakes: self.user.check.max_wakes,
            chat_resume: self.user.wait.chat_resume,
            routable_launchers: Some(match &self.schema2 {
                Some(schema2) => schema2
                    .catalog
                    .settings
                    .launcher
                    .profiles
                    .iter()
                    .filter(|(_, profile)| {
                        profile.send.as_ref().is_some_and(|send| {
                            send.first()
                                .is_some_and(|command| !command.trim().is_empty())
                        })
                    })
                    .map(|(name, _)| name.as_str().to_owned())
                    .collect(),
                None => self
                    .user
                    .launcher
                    .as_ref()
                    .and_then(toml::Value::as_table)
                    .into_iter()
                    .flat_map(|profiles| profiles.iter())
                    .filter(|(_, value)| value.is_table())
                    .filter(|(name, _)| {
                        crate::launcher::for_claim(self, Some(name.as_str()))
                            .ok()
                            .flatten()
                            .and_then(|profile| profile.send)
                            .is_some_and(|send| !send.is_empty() && !send[0].trim().is_empty())
                    })
                    .map(|(name, _)| name.clone())
                    .collect(),
            }),
            prefix: self.user.issues.prefix.clone(),
            default_type: self.user.issues.default_type.clone(),
            tags: self.user.tags.clone(),
            known_types: match &self.schema2 {
                Some(schema2) => schema2.catalog.types.keys().cloned().collect(),
                None => self
                    .config
                    .files_in("types", "toml")
                    .iter()
                    .filter(|path| path.is_file())
                    .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
                    .collect(),
            },
            type_fields: self.schema2.as_ref().map(Schema2::type_fields),
        })
    }

    pub fn store(&self) -> Result<Store> {
        Store::open(&self.db, self.store_opts()?)
    }

    /// Inspect a private copy without creating or modifying source sidecars.
    /// The caller must hold no SQLite connections to the source database and
    /// must retain the returned directory for the lifetime of the store.
    pub fn snapshot_store(&self) -> Result<(tempfile::TempDir, Store)> {
        let snapshot = tempfile::tempdir()?;
        let database = snapshot.path().join(DB_NAME);
        crate::commands::show_snapshot::copy(&self.db, &database)?;
        let store = Store::open_read_only(&database, self.store_opts()?)?;
        Ok((snapshot, store))
    }

    /// An explicit project path, relative to the primary checkout, never
    /// discovered by searching ancestors. `.` selects this same project.
    pub fn reference_location(&self, path: &str) -> Result<Location> {
        let root = if path == "." {
            self.root.clone()
        } else {
            self.checkout()
                .unwrap_or_else(|| self.root.clone())
                .join(path)
        };
        let missing = |root: &Path| {
            Error::new(
                Code::NotFound,
                format!(
                    "project checkout is missing or is not a directory: {}",
                    root.display()
                ),
            )
            .with_hint("check the project path or restore its local checkout")
        };
        if !root.is_dir() {
            return Err(missing(&root));
        }
        let root = std::fs::canonicalize(root)?;
        let git = git_info(&root);
        let root = match &git {
            Some(g) => g.primary.join(root.strip_prefix(&g.toplevel).map_err(|_| {
                Error::new(Code::Internal, "project path is outside its Git checkout")
            })?),
            None => root,
        };
        if !root.is_dir() {
            return Err(missing(&root));
        }
        let loc = Location {
            dir: root.join(DIR_NAME),
            root,
            git,
        };
        if !loc.installed() {
            return Err(loc.not_installed());
        }
        Ok(loc)
    }

    /// The primary checkout of the project's repository: where `trk run`
    /// makes worktrees from, and `TRK_REPO` for conditions.
    pub fn checkout(&self) -> Option<PathBuf> {
        self.project_git.as_ref().map(|g| g.primary.clone())
    }

    /// `[run] base`, with repository default-branch detection when omitted.
    pub fn base(&self) -> String {
        self.user
            .run
            .base
            .clone()
            .unwrap_or_else(|| detect_base(&self.root))
    }

    /// The checkout of the working directory, when it belongs to this
    /// project: the project root or one of its worktrees.
    pub fn here(&self) -> Option<PathBuf> {
        let g = self.git.as_ref()?;
        (g.primary == self.project_git.as_ref()?.primary).then(|| g.toplevel.clone())
    }

    pub fn check_timeout(&self) -> Result<std::time::Duration> {
        let d = parse_duration(&self.user.check.timeout)?;
        Ok(std::time::Duration::from_secs(d.as_secs().max(1) as u64))
    }

    /// `[run] worktrees`: absolute, `~/…`, or relative to the project root.
    pub fn worktrees_dir(&self) -> PathBuf {
        let p = expand_tilde(&self.user.run.worktrees);
        if p.is_absolute() {
            p
        } else {
            self.root.join(p)
        }
    }

    /// Per-session files written by `trk run`.
    pub fn sessions_dir(&self) -> PathBuf {
        self.dir.join("sessions")
    }

    /// Logs of running conditions.
    pub fn checks_dir(&self) -> PathBuf {
        self.dir.join("checks")
    }

    /// `TRK_DIR` for child processes, so they reach this project from any
    /// working directory.
    pub fn dir_env(&self) -> String {
        canonical(&self.dir).to_string_lossy().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trk_agent::routing::RoutingConfig;
    use trk_core::content::IssueContent;
    use trk_core::ops::{Edit, NewIssue};

    const HUMAN: &str = "human:catalog@example.test";
    const BUNDLE: &str = r#"
schema = 2
[issues]
prefix = "imported-settings-must-not-apply"
[exports.compositions]
local = "compositions.local"
[exports.types]
dormant = "types.dormant"
[types.base]
fields = ["request", "testing"]
[types.task]
extends = "types.base"
fields = ["request", "result"]
[types.dormant]
fields = []
[agents.reader]
tools = { mode = "none" }
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
[compositions.local]
types = { filing = "types.task" }
default_type = "filing"
[compositions.local.routes.filing]
agent = "agents.reader"
workflow = "workflows.notes"
"#;
    const PROJECT: &str = r#"
schema = 2
use = "kit.compositions.local"
[imports]
kit = "bundle.toml"
"#;

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        project: PathBuf,
        user: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("project");
            let project = root.join(DIR_NAME);
            let user = temp.path().join("user");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::create_dir_all(&user).unwrap();
            std::fs::write(project.join("bundle.toml"), BUNDLE).unwrap();
            std::fs::write(user.join("bundle.toml"), BUNDLE).unwrap();
            Self {
                _temp: temp,
                root,
                project,
                user,
            }
        }

        fn project(&self, text: &str) {
            std::fs::write(self.project.join("config.toml"), text).unwrap();
        }

        fn user(&self, text: &str) {
            std::fs::write(self.user.join("config.toml"), text).unwrap();
        }

        fn env(&self) -> Result<Env> {
            Env::with_config(
                Location {
                    root: self.root.clone(),
                    dir: self.project.clone(),
                    git: None,
                },
                &Global {
                    actor: Some(HUMAN.into()),
                    dir: None,
                    format: None,
                    json: true,
                    no_color: true,
                },
                ConfigDir::with_user_dir(&self.project, Some(self.user.clone())),
            )
        }

        fn store(&self, env: &Env) -> Store {
            Store::install(&env.db, env.store_opts().unwrap()).unwrap()
        }
    }

    fn filing() -> NewIssue {
        NewIssue {
            title: "Preserve the filing snapshot".into(),
            answers: Some(vec![
                ("result".into(), "Keep the author's result".into()),
                ("request".into(), "Keep the author's request".into()),
            ]),
            ..Default::default()
        }
    }

    #[test]
    fn active_default_and_filing_snapshot_come_from_catalog_not_files() {
        let f = Fixture::new();
        f.project(PROJECT);
        std::fs::create_dir(f.project.join("types")).unwrap();
        std::fs::write(f.project.join("types/stray.toml"), "not valid TOML").unwrap();
        let env = f.env().unwrap();
        assert_eq!(env.user.issues.default_type, "filing");
        assert_eq!(env.user.issues.prefix, "trk");
        let opts = env.store_opts().unwrap();
        assert_eq!(opts.known_types, ["filing"]);
        let fields = &opts.type_fields.as_ref().unwrap()["filing"];
        assert_eq!(fields.fields, ["request", "result"]);
        assert_eq!(
            fields.origin["origins"]
                .as_array()
                .unwrap()
                .iter()
                .map(|origin| origin["field"].clone())
                .collect::<Vec<_>>(),
            [
                serde_json::json!(["types", "base", "fields"]),
                serde_json::json!(["types", "task", "fields"]),
            ]
        );
        assert_eq!(
            fields.origin["lineage"]
                .as_array()
                .unwrap()
                .iter()
                .map(|reference| reference["identity"]["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["base", "task"]
        );
        let mut store = f.store(&env);
        let id = store.write(HUMAN, false, |c| c.create(filing())).unwrap();
        let issue = store.read(None, |c| c.issue(&id)).unwrap();
        assert_eq!(issue.issue_type, "filing");
        match issue.content {
            IssueContent::Fields {
                fields,
                answers,
                origin,
            } => {
                assert_eq!(fields, ["request", "result"]);
                assert_eq!(answers["request"], "Keep the author's request");
                assert_eq!(answers["result"], "Keep the author's result");
                assert_eq!(origin["reference"]["identity"]["name"], "task");
            }
            other => panic!("expected named filing content, got {other:?}"),
        }
    }

    #[test]
    fn inactive_exports_and_definition_names_are_rejected_at_store_admission() {
        let f = Fixture::new();
        f.project(PROJECT);
        let env = f.env().unwrap();
        let mut store = f.store(&env);
        for name in ["dormant", "kit.types.dormant", "task"] {
            let error = store
                .write(HUMAN, false, |c| {
                    c.create(NewIssue {
                        title: "Not selectable".into(),
                        issue_type: Some(name.into()),
                        ..Default::default()
                    })
                })
                .unwrap_err();
            assert_eq!(error.code(), Code::InvalidField);
            assert_eq!(error.to_json()["allowed"], serde_json::json!(["filing"]));
        }
    }

    #[test]
    fn orphan_reads_and_unrelated_edits_retain_historical_answers() {
        let f = Fixture::new();
        f.project(PROJECT);
        let mut store = f.store(&f.env().unwrap());
        let id = store.write(HUMAN, false, |c| c.create(filing())).unwrap();
        let before = store.read(None, |c| c.issue(&id)).unwrap().content;
        drop(store);

        f.project("schema = 2\n");
        let env = f.env().unwrap();
        assert!(env.user.issues.default_type.is_empty());
        let mut store = env.store().unwrap();
        assert_eq!(store.read(None, |c| c.issue(&id)).unwrap().content, before);
        store
            .write(HUMAN, false, |c| {
                c.edit(
                    &id,
                    Edit {
                        title: Some("Updated after the type was removed".into()),
                        priority: Some("P1".into()),
                        ..Default::default()
                    },
                )?;
                c.note(&id, "An unrelated note remains allowed", None)?;
                Ok(())
            })
            .unwrap();
        let issue = store.read(None, |c| c.issue(&id)).unwrap();
        assert_eq!(issue.title, "Updated after the type was removed");
        assert_eq!(issue.priority, "P1");
        assert_eq!(issue.issue_type, "filing");
        assert_eq!(issue.content, before);
        let error = store
            .write(HUMAN, false, |c| c.create(filing()))
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
    }

    #[test]
    fn user_catalog_and_typed_settings_project_without_launcher_deep_merge() {
        let f = Fixture::new();
        f.user(&format!(
            "{PROJECT}\n[user]\nemail = 'user@example.test'\n\
             [issues]\nprefix = 'shared'\n\
             [queue]\nmax_wakes = 0\ngc = false\n\
             [launcher]\nuse = ['terminal']\nsend_delay = 0\n\
             [launcher.profiles.terminal]\n\
             send = ['old-send', '{{name}}']\nattach = ['old-attach', '{{name}}']\n"
        ));
        f.project(
            "schema = 2\n[issues]\nprefix = 'local'\n\
             [queue]\ntimeout = '2m'\n\
             [launcher.profiles.terminal]\nsend = ['new-send', '{name}']\n",
        );
        let env = f.env().unwrap();
        assert_eq!(env.user.user.email.as_deref(), Some("user@example.test"));
        assert_eq!(env.user.issues.prefix, "local");
        assert_eq!(env.user.issues.default_type, "filing");
        assert_eq!(env.store_opts().unwrap().known_types, ["filing"]);
        assert_eq!(env.user.check.max_wakes, 0);
        assert!(!env.user.check.gc);
        assert_eq!(env.user.check.timeout, "2m");
        let launcher = crate::launcher::for_claim(&env, Some("terminal"))
            .unwrap()
            .unwrap();
        assert_eq!(launcher.send.unwrap(), ["new-send", "{name}"]);
        assert!(launcher.attach.is_none());
        assert_eq!(launcher.send_delay, Some(0));
        assert_eq!(
            env.store_opts().unwrap().routable_launchers.unwrap(),
            ["terminal"]
        );
        assert!(env.user.harness.is_empty());
    }

    #[test]
    fn unversioned_project_keeps_settings_layers_and_whole_file_shadowing() {
        let f = Fixture::new();
        f.user(
            "[user]\nemail = 'legacy@example.test'\n\
             [run]\nverify = 'user-check'\n[issues]\ndefault_type = 'task'\n",
        );
        f.project("[issues]\nprefix = 'local'\n");
        for root in [&f.user, &f.project] {
            std::fs::create_dir(root.join("types")).unwrap();
            std::fs::create_dir(root.join("agents")).unwrap();
            std::fs::write(root.join("agents/reader.toml"), "").unwrap();
        }
        std::fs::write(
            f.user.join("types/task.toml"),
            "description = 'User type'\nagent = 'reader'\nworktree = false\nguidance = 'User-only guidance'\n",
        )
        .unwrap();
        std::fs::write(
            f.project.join("types/task.toml"),
            "description = 'Project type'\nagent = 'reader'\n",
        )
        .unwrap();
        let env = f.env().unwrap();
        assert!(env.schema2.is_none());
        assert_eq!(env.user.user.email.as_deref(), Some("legacy@example.test"));
        assert_eq!(env.user.run.verify, "user-check");
        assert_eq!(env.user.issues.prefix, "local");
        assert_eq!(env.user.issues.default_type, "task");
        assert!(env.store_opts().unwrap().type_fields.is_none());
        let route = RoutingConfig::new(&env.config)
            .resolve("task", None)
            .unwrap();
        assert_eq!(route.description, "Project type");
        assert!(route.worktree);
        assert!(route.guidance.is_none());
        assert_eq!(route.type_layer, "project");
        let mut store = f.store(&env);
        let id = store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    title: "Legacy issue".into(),
                    description: "Legacy description".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        assert_eq!(
            store.read(None, |c| c.issue(&id)).unwrap().content,
            IssueContent::LegacyDescription {
                text: "Legacy description".into(),
            }
        );
    }

    #[test]
    fn schema2_requires_explicit_user_migration_but_allows_empty_user_root() {
        let f = Fixture::new();
        f.project(PROJECT);
        f.user("[user]\nemail = 'legacy@example.test'\n");
        let error = f.env().err().unwrap();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.message().contains("unversioned user configuration"));
        assert!(error.message().contains(f.user.to_str().unwrap()));
        assert!(error.hint().unwrap().contains("migrate"));
        f.user("# An otherwise empty shared configuration\n");
        assert_eq!(f.env().unwrap().user.issues.default_type, "filing");
    }

    #[test]
    fn explicit_versions_never_fall_back_and_legacy_project_never_auto_cuts_over() {
        let f = Fixture::new();
        for text in ["schema = 99\n", "schema = 2\nunexpected = true\n"] {
            f.project(text);
            assert_eq!(f.env().err().unwrap().code(), Code::ConfigInvalid);
        }
        f.project(PROJECT);
        f.user("schema = 99\n");
        assert_eq!(f.env().err().unwrap().code(), Code::ConfigInvalid);

        f.project("[issues]\ndefault_type = 'legacy'\n");
        f.user("schema = 2\n[user]\nemail = 'explicit@example.test'\n");
        let env = f.env().unwrap();
        assert!(env.schema2.is_none());
        assert_eq!(
            env.user.user.email.as_deref(),
            Some("explicit@example.test")
        );
        assert_eq!(env.user.issues.default_type, "legacy");
        assert!(env.store_opts().unwrap().type_fields.is_none());
    }

    #[test]
    fn snapshot_store_does_not_create_source_sidecars() {
        let f = Fixture::new();
        f.project(PROJECT);
        let env = f.env().unwrap();
        let mut store = f.store(&env);
        let id = store.write(HUMAN, false, |c| c.create(filing())).unwrap();
        drop(store);
        let database = std::fs::read(&env.db).unwrap();
        let sidecars = [f.project.join("trk.db-wal"), f.project.join("trk.db-shm")];
        for path in &sidecars {
            assert!(!path.exists());
        }
        let (_directory, snapshot) = env.snapshot_store().unwrap();
        let issue = snapshot.read(None, |c| c.issue(&id)).unwrap();
        assert_eq!(issue.issue_type, "filing");
        assert_eq!(
            match issue.content {
                IssueContent::Fields { answers, .. } => answers["request"].clone(),
                other => panic!("expected named filing content, got {other:?}"),
            },
            "Keep the author's request"
        );
        assert_eq!(std::fs::read(&env.db).unwrap(), database);
        for path in &sidecars {
            assert!(!path.exists());
        }
    }

    #[test]
    fn typed_launcher_names_do_not_collide_with_legacy_reserved_settings() {
        let f = Fixture::new();
        for name in ["use", "send_delay", "send_retries", "send_retry_delay"] {
            f.project(&format!(
                "schema = 2\n[launcher]\nuse = ['{name}']\nsend_delay = 0\n\
                 [launcher.profiles.{name}]\n\
                 available = ['not-executed']\nsend = ['send-{name}', '{{name}}']\n",
            ));
            let env = f.env().unwrap();
            let launcher = crate::launcher::for_claim(&env, Some(name))
                .unwrap()
                .unwrap();
            assert_eq!(launcher.name.as_deref(), Some(name));
            assert_eq!(
                launcher.send.unwrap(),
                [format!("send-{name}"), "{name}".into()]
            );
            assert_eq!(launcher.send_delay, Some(0));
            assert_eq!(
                env.store_opts().unwrap().routable_launchers.unwrap(),
                [name]
            );
        }
    }
}
