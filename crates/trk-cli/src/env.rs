//! Installation storage never follows the invocation checkout. Resolve Git
//! separately for commands that need a workspace.

use std::path::{Path, PathBuf};
use std::process::Command;

use trk_core::config::{ConfigDir, UserConfig, parse_duration};
use trk_core::context::{RepositoryWorkspace, RunPaths, TrackerHome};
use trk_core::error::{Code, Error, Result};
use trk_core::repository::Checkout;
use trk_core::{Store, StoreOpts};

use crate::Global;
use crate::schema2::Schema2;

pub(crate) const DIR_NAME: &str = ".trk";
pub(crate) const DB_NAME: &str = trk_core::context::DB_NAME;
pub(crate) const HOME_VERSION: &str = "home-version";
pub(crate) const HOME_FORMAT: &str = "1\n";

pub(crate) struct Env {
    pub loc: Location,
    pub config: ConfigDir,
    pub user: UserConfig,
    pub schema2: Schema2,
    pub actor: Option<String>,
    pub caller: Option<trk_app::tracking::Caller>,
}

#[derive(Debug, Clone)]
pub(crate) struct GitInfo {
    /// The checkout the working directory is in (possibly a linked worktree).
    pub toplevel: PathBuf,
    /// The repository's primary checkout, shared by all its worktrees.
    pub primary: PathBuf,
}

pub(crate) fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub(crate) fn expand_tilde(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

fn canonical(p: impl AsRef<Path>) -> PathBuf {
    let p = p.as_ref();
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// A Git hook or parent tool may export a different checkout and index.
pub(crate) fn clear_git_context(command: &mut Command) -> &mut Command {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(key);
    }
    command
}

pub(crate) fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    clear_git_context(&mut command).arg("-C").arg(dir);
    command
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git_command(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The checkout of `dir` and the primary checkout of its repository. The
/// primary checkout is the first entry of `git worktree list`; -z avoids
/// quoting paths that contain spaces or newlines.
pub(crate) fn git_info(dir: &Path) -> Option<GitInfo> {
    let toplevel = canonical(git(dir, &["rev-parse", "--show-toplevel"])?);
    let out = git_command(dir)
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
    let ceiling = std::env::var_os("GIT_CEILING_DIRECTORIES");
    let toplevel = dir
        .ancestors()
        .take_while(|path| {
            *path == dir
                || !ceiling
                    .as_ref()
                    .is_some_and(|paths| std::env::split_paths(paths).any(|stop| stop == *path))
        })
        .find(|path| path.join(".git").exists())?;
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
pub(crate) fn detect_base(primary: &Path) -> String {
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
pub(crate) fn git_exclude(dir: &Path, pattern: &str) -> Result<()> {
    use std::fs::{self, File, OpenOptions};
    use std::io::{ErrorKind, Write};

    let Some(ex) = exclude_file(dir) else {
        return Ok(());
    };
    let prefix = git(dir, &["rev-parse", "--show-prefix"])
        .ok_or_else(|| std::io::Error::other("could not resolve Git exclude prefix"))?;
    let pattern = format!("/{prefix}{}", pattern.trim_start_matches('/'));
    let parent = ex
        .parent()
        .ok_or_else(|| std::io::Error::other("Git exclude path has no parent"))?;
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

/// A home is an explicit installation, not any directory containing `SQLite`.
pub(crate) fn tracker_home() -> Result<TrackerHome> {
    let path = match std::env::var_os("TRK_HOME") {
        Some(path) if path.is_empty() => {
            return Err(trk_core::error::bad_args("TRK_HOME cannot be empty"));
        }
        Some(path) => std::path::absolute(path)?,
        None => user_home()?.join(DIR_NAME),
    };
    // Resolve existing ancestors too: the leaf may not exist until install.
    let mut parent = path.as_path();
    let dir = loop {
        match std::fs::canonicalize(parent) {
            Ok(root) if parent == path => break root,
            Ok(root) => break root.join(path.strip_prefix(parent).map_err(std::io::Error::other)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                parent = parent.parent().ok_or(error)?;
            }
            Err(error) => return Err(error.into()),
        }
    };
    if dir.to_str().is_none() {
        return Err(trk_core::error::bad_args("TRK_HOME must be a UTF-8 path"));
    }
    Ok(TrackerHome::new(dir))
}

fn installed(home: &TrackerHome) -> bool {
    home.db.is_file()
        && home.dir.join("config.toml").is_file()
        && std::fs::read(home.dir.join(HOME_VERSION)).is_ok_and(|v| v == HOME_FORMAT.as_bytes())
}

/// Ledger and completion reads need neither Git discovery nor catalog policy.
pub(crate) fn installed_home() -> Result<TrackerHome> {
    let home = tracker_home()?;
    if !installed(&home) {
        return Err(not_installed(&home));
    }
    Ok(home)
}

pub(crate) fn read_installation() -> Result<Store> {
    let home = installed_home()?;
    Store::open_read_only(&home.db, StoreOpts::default())
}

fn not_installed(home: &TrackerHome) -> Error {
    if std::fs::read(home.dir.join(HOME_VERSION)).is_ok_and(|v| v != HOME_FORMAT.as_bytes()) {
        return Error::new(Code::NotInstalled,
            format!("unsupported installation version at {} (expected {})", home.dir.display(), HOME_FORMAT.trim_end()))
            .with_hint("Check TRK_HOME. Use the original matching binary to run `trk server stop` and `trk backup /path/to/copy.db`; preserve the entire home before previewing `trk upgrade --json`. Never edit home-version.");
    }
    Error::new(
        Code::NotInstalled,
        format!("no supported user installation at {}", home.dir.display()),
    )
    .with_hint("run `trk install` once in an empty TRK_HOME (default ~/.trk); preserve old project trackers for offline migration")
}

pub(crate) fn user_home() -> Result<PathBuf> {
    let home = home();
    if !home.is_absolute() {
        return Err(trk_core::error::bad_args(
            "set HOME to an absolute user directory",
        ));
    }
    Ok(canonical(home))
}

#[derive(Clone)]
pub(crate) struct Location {
    pub root: PathBuf,
    pub home: TrackerHome,
    /// Invocation checkout, used only to identify a manual claim's worktree.
    pub git: Option<GitInfo>,
    /// Checkout containing the selected project, independent of invocation.
    pub project_git: Option<GitInfo>,
}

impl Location {
    pub(crate) fn find(g: &Global) -> Result<Location> {
        Self::find_with(g, git_info)
    }

    fn find_with(_g: &Global, lookup: fn(&Path) -> Option<GitInfo>) -> Result<Location> {
        let home = tracker_home()?;
        let cwd = std::env::current_dir()?;
        let git = lookup(&cwd);
        let root = git.as_ref().map_or(cwd, |g| g.primary.clone());
        Ok(Location {
            home,
            root,
            git,
            project_git: None,
        })
    }

    fn select_repository(&mut self, checkout: &Checkout) {
        self.root = PathBuf::from(&checkout.primary_root);
        self.project_git = Some(GitInfo {
            toplevel: self.root.clone(),
            primary: self.root.clone(),
        });
    }

    fn worktrees_dir(&self, schema: &Schema2) -> Result<PathBuf> {
        let setting = schema
            .catalog
            .settings
            .run
            .worktrees
            .as_deref()
            .ok_or_else(|| {
                Error::new(
                    Code::ConfigInvalid,
                    "missing resolved run.worktrees setting",
                )
            })?;
        Ok(self.home.dir.join(expand_tilde(setting)))
    }

    pub(crate) fn issue_worktree(
        &self,
        schema: &Schema2,
        id: &str,
        repository: Option<&str>,
    ) -> Result<PathBuf> {
        let mut root = self.worktrees_dir(schema)?;
        // Explicit custom roots retain their configured layout. Synthetic
        // catalog samples have no registered repository identity.
        if schema.catalog.settings.run.worktrees.as_deref() == Some("worktrees")
            && let Some(repository) = repository
        {
            root.push(repository);
        }
        Ok(root.join(id))
    }

    /// The home can live anywhere; its path never selects a checkout subdirectory.
    pub(crate) fn run_paths(
        &self,
        schema: &Schema2,
        id: &str,
        repository_id: Option<&str>,
        session: &str,
    ) -> Result<RunPaths<'_>> {
        let repository = if let Some(git) = &self.project_git {
            let worktree = self.issue_worktree(schema, id, repository_id)?;
            Some(RepositoryWorkspace {
                primary: &git.primary,
                cwd: worktree.clone(),
                worktree,
            })
        } else {
            None
        };
        Ok(RunPaths {
            project_root: self.root.clone(),
            session_dir: self.home.sessions_dir().join(session),
            configuration: match &repository {
                Some(repo) => Some(repo.primary.join(DIR_NAME).join("config.toml")),
                None => schema.user_manifest.clone(),
            },
            repository,
        })
    }

    pub(crate) fn installed(&self) -> bool {
        installed(&self.home)
    }

    pub(crate) fn not_installed(&self) -> Error {
        not_installed(&self.home)
    }
}

impl Env {
    /// Queue control and wait selection have no invocation checkout. In
    /// particular an unassociated timer must not even probe Git.
    pub(crate) fn installation(g: &Global) -> Result<Self> {
        let home = installed_home()?;
        Self::at(
            Location {
                root: home.dir.clone(),
                home,
                git: None,
                project_git: None,
            },
            g,
        )
    }

    pub(crate) fn new_with_repository(g: &Global, checkout: &Checkout) -> Result<Self> {
        let mut loc = Location::find(g)?;
        if !loc.installed() {
            return Err(loc.not_installed());
        }
        loc.select_repository(checkout);
        let config = ConfigDir::new(&loc.home.dir);
        Self::resolve(loc, config, g.actor.clone())
    }

    pub(crate) fn for_repository(&self, checkout: &Checkout) -> Result<Self> {
        let mut loc = self.loc.clone();
        loc.select_repository(checkout);
        let mut selected = Self::resolve(loc, self.config.clone(), self.actor.clone())?;
        selected.caller.clone_from(&self.caller);
        Ok(selected)
    }

    pub(crate) fn reload(&self) -> Result<Self> {
        let mut selected =
            Self::resolve(self.loc.clone(), self.config.clone(), self.actor.clone())?;
        selected.caller.clone_from(&self.caller);
        Ok(selected)
    }

    /// Select from persisted identity, never from cwd or a previous issue in a batch.
    pub(crate) fn for_issue(&self, issue: &serde_json::Value) -> Result<Option<Self>> {
        let Some(repository) = issue.get("repository").filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        let checkout = <Checkout as serde::Deserialize>::deserialize(repository)?;
        self.for_stored_checkout(&checkout)
            .map_err(|error| match issue["id"].as_str() {
                Some(id) => error.with_issue(id),
                None => error,
            })
    }

    pub(crate) fn for_stored_checkout(&self, checkout: &Checkout) -> Result<Option<Self>> {
        checkout.check_metadata()?;
        if self
            .loc
            .project_git
            .as_ref()
            .is_some_and(|git| git.primary == Path::new(&checkout.primary_root))
        {
            return Ok(None);
        }
        self.for_repository(checkout).map(Some)
    }

    /// Require an initialized installation before resolving the catalog or opening `SQLite`.
    pub(crate) fn new(g: &Global) -> Result<Env> {
        let loc = Location::find(g)?;
        if !loc.installed() {
            return Err(loc.not_installed());
        }
        Env::at(loc, g)
    }

    pub(crate) fn new_readonly(g: &Global) -> Result<Env> {
        let loc = Location::find_with(g, git_info_readonly)?;
        if !loc.installed() {
            return Err(loc.not_installed());
        }
        Self::at(loc, g)
    }

    pub(crate) fn at(loc: Location, g: &Global) -> Result<Env> {
        let config = ConfigDir::new(&loc.home.dir);
        Self::resolve(loc, config, g.actor.clone())
    }

    fn resolve(loc: Location, config: ConfigDir, actor: Option<String>) -> Result<Self> {
        let schema2 = match &loc.project_git {
            Some(git) => Schema2::for_repository(&config, &git.primary)?,
            None => Schema2::load(&config)?,
        };
        let user = schema2.user_config(loc.project_git.is_some())?;
        let actor = actor.or_else(|| user.user.email.as_ref().map(|e| format!("human:{e}")));
        Ok(Env {
            loc,
            config,
            user,
            schema2,
            actor,
            caller: None,
        })
    }

    /// Discovery output contains source locations, never command bodies or secrets.
    pub(crate) fn catalog_context(&self, name: &str) -> serde_json::Value {
        use serde_json::json;
        use trk_core::config_v2::effective_settings::SettingOrigin;
        let schema = &self.schema2;
        let catalog = &schema.catalog;
        let selected = catalog.types.get(name).map(|active| {
            let workflow = &active.route.value.workflow;
            let definition = &catalog.resources.workflows[&workflow.identity];
            let binding = catalog.bindings.get(&workflow.identity);
            json!({
                "type": name,
                "agent": active.route.value.agent,
                "workflow": workflow,
                "route_origins": active.route.origins,
                "workspace": definition.workspace,
                "landing": binding.map(|b| &b.value.landing),
                "landing_origins": binding.map(|b| &b.origins),
            })
        });
        let settings: std::collections::BTreeMap<_, _> = catalog
            .settings
            .provenance
            .iter()
            .filter(|(_, origins)| {
                origins
                    .iter()
                    .any(|origin| matches!(origin, SettingOrigin::Source(_)))
            })
            .map(|(field, origins)| (field.join("."), origins))
            .collect();
        json!({
            "repository_root": self.loc.project_git.as_ref().map(|git| &git.primary),
            "manifests": schema.user.iter().chain([&schema.project]).map(|graph| &graph.root).collect::<Vec<_>>(),
            "composition": catalog.composition,
            "default_type": catalog.default_for(self.loc.project_git.is_some()),
            "selected": selected,
            "settings": settings,
        })
    }

    pub(crate) fn actor(&self) -> Result<&str> {
        self.actor.as_deref().ok_or_else(|| {
            Error::new(Code::BadArgs, "no acting actor").with_hint(
                "set [user] email in the tracker home's config.toml, TRK_ACTOR, or pass --as human:<email>",
            )
        })
    }

    pub(crate) fn agent_lease(&self) -> Result<jiff::SignedDuration> {
        parse_duration(&self.user.claims.agent_lease)
    }

    pub(crate) fn store_opts(&self) -> Result<StoreOpts> {
        let mut opts = self.installation_opts()?;
        let caller = match &self.caller {
            Some(caller) => caller.clone(),
            None => self.invocation()?,
        };
        opts.now = caller.now.and_then(|s| s.parse().ok());
        opts.run_authority = caller.authority;
        Ok(opts)
    }

    pub(crate) fn invocation(&self) -> Result<trk_app::tracking::Caller> {
        let authority = std::env::var("TRK_RUN_ID")
            .ok()
            .filter(|id| !id.is_empty())
            .map(|run_id| -> Result<_> {
                let generation = std::env::var("TRK_AUTHORITY_GENERATION")
                    .ok()
                    .filter(|value| !value.is_empty())
                    .map(|value| {
                        value
                            .parse::<i64>()
                            .map_err(|_| {
                                trk_core::error::bad_args(
                                    "TRK_AUTHORITY_GENERATION must be an integer",
                                )
                            })?
                            .try_into()
                            .map_err(trk_core::error::bad_args)
                    })
                    .transpose()?;
                Ok(trk_core::run::RunAuthority {
                    run_id: run_id.try_into().map_err(trk_core::error::bad_args)?,
                    generation,
                })
            })
            .transpose()?;
        Ok(trk_app::tracking::Caller {
            actor: self.actor.clone(),
            authority,
            now: std::env::var("TRK_NOW").ok(),
            context: None,
        })
    }

    /// Server requests supply their own authority, independent of the CLI
    /// environment of the process that opened the listener.
    pub(crate) fn installation_opts(&self) -> Result<StoreOpts> {
        Ok(StoreOpts {
            run_authority: None,
            now: None,
            agent_lease: self.agent_lease()?,
            check_interval: parse_duration(&self.user.check.interval)?,
            max_wakes: self.user.check.max_wakes,
            chat_resume: self.user.wait.chat_resume,
            queue: self.user.check.clone(),
            worker_limits: std::sync::Arc::new(crate::worker::Limits(self.config.clone())),
            worker_capacity: self
                .schema2
                .catalog
                .settings
                .capacity
                .slots
                .map(std::num::NonZeroUsize::get),
            routable_launchers: Some(
                self.schema2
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
            ),
            issue_prefix: self.schema2.catalog.settings.issues.prefix.clone(),
            default_type: self.user.issues.default_type.clone(),
            tags: self.user.tags.clone(),
            known_types: self.schema2.catalog.types.keys().cloned().collect(),
            type_fields: Some(self.schema2.type_fields()?),
        })
    }

    pub(crate) fn store(&self) -> Result<Store> {
        Store::open(&self.loc.home.db, self.store_opts()?)
    }

    /// Inspect a private copy without creating or modifying source sidecars.
    /// The caller must hold no `SQLite` connections to the source database and
    /// must retain the returned directory for the lifetime of the store.
    pub(crate) fn snapshot_store(&self) -> Result<(tempfile::TempDir, Store)> {
        let snapshot = tempfile::tempdir()?;
        let database = snapshot.path().join(DB_NAME);
        crate::commands::show_snapshot::copy(&self.loc.home.db, &database)?;
        let store = Store::open_read_only(&database, self.store_opts()?)?;
        Ok((snapshot, store))
    }

    /// `[run] base`, with repository default-branch detection when omitted.
    pub(crate) fn base(&self) -> String {
        self.user.run.base.clone().unwrap_or_else(|| {
            self.loc
                .project_git
                .as_ref()
                .map_or_else(String::new, |git| detect_base(&git.primary))
        })
    }

    /// `[run] worktrees`: absolute, `~/…`, or relative to `TRK_HOME`.
    pub(crate) fn worktrees_dir(&self) -> Result<PathBuf> {
        self.loc.worktrees_dir(&self.schema2)
    }

    pub(crate) fn launch_env(&self, run_id: &str) -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::from([
            (
                "TRK_HOME".into(),
                self.loc.home.dir.to_string_lossy().into_owned(),
            ),
            ("TRK_RUN_ID".into(), run_id.into()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trk_core::content::IssueContent;
    use trk_core::ops::{Edit, NewIssue};

    const HUMAN: &str = "human:catalog@example.test";
    const BUNDLE: &str = r#"
schema = 2
[issues]
default_type = "dormant"
[exports.compositions]
local = "compositions.local"
[exports.types]
dormant = "types.dormant"
[types.base]
repository = "optional"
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
[harnesses.test]
command = "test"
tool_policy = { none = [] }
[compute.profiles.test]
harness = "harnesses.test"
[compositions.local]
types = { filing = "types.task" }
default_type = "filing"
compute = { default = "compute.test" }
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
        home: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("project");
            let home = temp.path().join("state");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("bundle.toml"), BUNDLE).unwrap();
            Self {
                _temp: temp,
                root,
                home,
            }
        }

        fn manifest(&self, text: &str) {
            std::fs::write(self.home.join("config.toml"), text).unwrap();
        }

        fn env(&self) -> Result<Env> {
            Env::at(
                Location {
                    root: self.root.clone(),
                    home: TrackerHome::new(self.home.clone()),
                    project_git: None,
                    git: None,
                },
                &Global {
                    actor: Some(HUMAN.into()),
                    dir: None,
                    format: None,
                    json: true,
                    no_color: true,
                },
            )
        }

        fn store(env: &Env) -> Store {
            Store::install(&env.loc.home.db, env.store_opts().unwrap()).unwrap()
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
        f.manifest(PROJECT);
        std::fs::create_dir(f.home.join("types")).unwrap();
        std::fs::write(f.home.join("types/stray.toml"), "not valid TOML").unwrap();
        let env = f.env().unwrap();
        assert_eq!(env.user.issues.default_type, "filing");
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
        let mut store = Fixture::store(&env);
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
            other @ IssueContent::LegacyDescription { .. } => {
                panic!("expected named filing content, got {other:?}")
            }
        }
    }

    #[test]
    fn inactive_exports_and_definition_names_are_rejected_at_store_admission() {
        let f = Fixture::new();
        f.manifest(PROJECT);
        let env = f.env().unwrap();
        let mut store = Fixture::store(&env);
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
        f.manifest(PROJECT);
        let mut store = Fixture::store(&f.env().unwrap());
        let id = store.write(HUMAN, false, |c| c.create(filing())).unwrap();
        let before = store.read(None, |c| c.issue(&id)).unwrap().content;
        drop(store);

        f.manifest("schema = 2\n");
        let env = f.env().unwrap();
        assert_eq!(env.user.issues.default_type, "");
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
        f.manifest(&format!(
            "{PROJECT}\n[user]\nemail = 'user@example.test'\n\
             [queue]\nmax_wakes = 0\ngc = false\ntimeout = '2m'\n\
             concurrency = 3\n[queue.pools]\nshared-db = 1\nbuild = 5\n\
             [launcher]\nuse = ['terminal']\nsend_delay = 0\n\
             [launcher.profiles.terminal]\n\
             send = ['old-send', '{{name}}']\nattach = ['old-attach', '{{name}}']\n"
        ));
        std::fs::create_dir_all(f.root.join(DIR_NAME)).unwrap();
        std::fs::write(
            f.root.join(".trk/config.toml"),
            "schema = 2\n\
             [launcher.profiles.terminal]\nsend = ['new-send', '{name}']\n",
        )
        .unwrap();
        let mut loc = f.env().unwrap().loc;
        loc.project_git = Some(GitInfo {
            toplevel: f.root.clone(),
            primary: f.root.clone(),
        });
        let env = Env::resolve(loc, ConfigDir::new(&f.home), None).unwrap();
        assert_eq!(env.user.user.email.as_deref(), Some("user@example.test"));
        assert_eq!(env.user.issues.default_type, "filing");
        assert_eq!(env.store_opts().unwrap().known_types, ["filing"]);
        assert_eq!(env.user.check.max_wakes, 0);
        assert!(!env.user.check.gc);
        assert_eq!(env.user.check.timeout, "2m");
        assert_eq!(env.user.check.concurrency, 3);
        assert_eq!(env.user.check.pools["shared-db"], 1);
        assert_eq!(env.user.check.pools["build"], 5);
        assert_eq!(env.user.check.pools["github"], 4);
        let launcher = &env.schema2.catalog.settings.launcher;
        let profile = launcher.profiles.values().next().unwrap();
        assert_eq!(profile.send.as_ref().unwrap(), &["new-send", "{name}"]);
        assert!(profile.attach.is_none());
        assert_eq!(launcher.send_delay, Some(0));
        assert_eq!(
            env.store_opts().unwrap().routable_launchers.unwrap(),
            ["terminal"]
        );
    }

    #[test]
    fn unversioned_project_is_refused_without_writes() {
        let f = Fixture::new();
        let text = "[issues]\nprefix = 'local'\n";
        f.manifest(text);
        let error = f.env().err().unwrap();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.message().contains("unsupported unversioned"));
        assert_eq!(
            std::fs::read_to_string(f.home.join("config.toml")).unwrap(),
            text
        );
        assert!(!f.home.join(DB_NAME).exists());
    }

    #[test]
    fn invalid_prefix_is_rejected_without_rewriting_configuration() {
        let f = Fixture::new();
        let text = "schema = 2\n[issues]\nprefix = 'Local'\n";
        f.manifest(text);
        let error = f.env().err().unwrap();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.message().contains("prefix"), "{error}");
        assert_eq!(
            std::fs::read_to_string(f.home.join("config.toml")).unwrap(),
            text
        );
        assert!(!f.home.join(DB_NAME).exists());
    }

    #[test]
    fn empty_installation_manifest_is_not_an_inheritance_request() {
        let f = Fixture::new();
        f.manifest("# no explicit schema\n");
        let error = f.env().err().unwrap();
        assert_eq!(error.code(), Code::ConfigInvalid);
        assert!(error.message().contains(f.home.to_str().unwrap()));
    }

    #[test]
    fn explicit_versions_never_fall_back_and_legacy_project_never_auto_cuts_over() {
        let f = Fixture::new();
        for text in ["schema = 99\n", "schema = 2\nunexpected = true\n"] {
            f.manifest(text);
            assert_eq!(f.env().err().unwrap().code(), Code::ConfigInvalid);
        }
    }

    #[test]
    fn snapshot_store_does_not_create_source_sidecars() {
        let f = Fixture::new();
        f.manifest(PROJECT);
        let env = f.env().unwrap();
        let mut store = Fixture::store(&env);
        let id = store.write(HUMAN, false, |c| c.create(filing())).unwrap();
        drop(store);
        let database = std::fs::read(&env.loc.home.db).unwrap();
        let sidecars = [
            env.loc.home.dir.join("trk.db-wal"),
            env.loc.home.dir.join("trk.db-shm"),
        ];
        for path in &sidecars {
            assert!(!path.exists());
        }
        let (_directory, snapshot) = env.snapshot_store().unwrap();
        let issue = snapshot.read(None, |c| c.issue(&id)).unwrap();
        assert_eq!(issue.issue_type, "filing");
        assert_eq!(
            match issue.content {
                IssueContent::Fields { answers, .. } => answers["request"].clone(),
                other @ IssueContent::LegacyDescription { .. } =>
                    panic!("expected named filing content, got {other:?}"),
            },
            "Keep the author's request"
        );
        assert_eq!(std::fs::read(&env.loc.home.db).unwrap(), database);
        for path in &sidecars {
            assert!(!path.exists());
        }
    }

    #[test]
    fn typed_launcher_names_do_not_collide_with_legacy_reserved_settings() {
        let f = Fixture::new();
        for name in ["use", "send_delay", "send_retries", "send_retry_delay"] {
            f.manifest(&format!(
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
                launcher.profile.send.unwrap(),
                [format!("send-{name}"), "{name}".into()]
            );
            assert_eq!(launcher.send_delay, Some(0));
            assert_eq!(
                env.store_opts().unwrap().routable_launchers.unwrap(),
                [name]
            );
        }
    }

    #[test]
    fn retained_profile_lookup_never_uses_current_selection_or_terminal_template() {
        let f = Fixture::new();
        f.manifest(
            "schema = 2\n[launcher]\nuse = ['current']\nsend_retries = 9\n\
             [launcher.profiles.current]\nsend = ['wrong-send']\n\
             [launcher.profiles.retained]\nname = 'terminal-{id}'\n\
             available = ['not-executed']\nsend = ['retained-send', '{name}']\n\
             send_retries = 1\n",
        );
        let env = f.env().unwrap();
        let launcher = crate::launcher::for_claim(&env, Some("retained"))
            .unwrap()
            .unwrap();
        assert_eq!(launcher.name.as_deref(), Some("retained"));
        assert_eq!(launcher.terminal_name(&[("id", "ABC")]), "terminal-abc");
        assert_eq!(launcher.profile.send.unwrap(), ["retained-send", "{name}"]);
        assert_eq!(launcher.send_retries, Some(1));
        for name in [None, Some("")] {
            assert!(crate::launcher::for_claim(&env, name).unwrap().is_none());
        }
        for name in ["missing", "terminal-{id}"] {
            let error = crate::launcher::for_claim(&env, Some(name)).unwrap_err();
            assert_eq!(error.code(), Code::ConfigInvalid);
            assert!(
                error
                    .message()
                    .contains(&format!("missing launcher.profiles.{name}"))
            );
        }
    }
}
