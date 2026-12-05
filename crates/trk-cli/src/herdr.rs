//! Place issue sessions in dedicated spaces or named project-space tabs.

use std::process::Command;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

mod cleanup;
pub(crate) use cleanup::{close_session, mark_closed, record_session};

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Placement {
    Visible {
        space: String,
        tab: String,
        pane: String,
    },
    Failed {
        reason: String,
    },
}

impl Placement {
    pub fn description(&self) -> String {
        match self {
            Self::Visible { space, .. } => format!("Herdr space {space}"),
            Self::Failed { reason } => {
                format!("Herdr placement failed: {reason}; session and claim retained")
            }
        }
    }

    pub fn warning(&self) -> Option<String> {
        match self {
            Self::Failed { .. } => Some(self.description()),
            _ => None,
        }
    }
}

pub(crate) fn command(program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{program} {}: {} {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim(),
        ));
    }
    Ok(out.stdout)
}

pub(crate) fn json_command(program: &str, args: &[&str]) -> Result<Value, String> {
    serde_json::from_slice(&command(program, args)?)
        .map_err(|e| format!("invalid JSON from {program}: {e}"))
}

// A direct pane in the intended space/tab is the visibility proof.
fn visible_pane<'a>(
    ui: &'a Value,
    space: &str,
    cwd: &str,
    title: &str,
    terminal: &str,
    shared_tab: Option<&str>,
) -> Option<(&'a str, &'a str)> {
    let space = ui["spaces"].as_array()?.iter().find(|s| s["id"] == space)?;
    if shared_tab.is_none() {
        let folder_matches = space["folder"] == cwd
            || space["folder"].as_str().is_some_and(|folder| {
                std::fs::canonicalize(folder)
                    .ok()
                    .is_some_and(|path| std::fs::canonicalize(cwd).is_ok_and(|root| root == path))
            });
        if !folder_matches || space["name"] != title {
            return None;
        }
    }
    for tab in space["tabs"].as_array()? {
        if shared_tab.is_some_and(|id| tab["id"] != id || tab["name"] != title) {
            continue;
        }
        for pane in tab["terminals"].as_array()? {
            if pane["terminal"] == terminal {
                return Some((tab["id"].as_str()?, pane["pane"].as_str()?));
            }
        }
    }
    None
}

pub fn available() -> Result<(), String> {
    json_command("herdr-app", &["ls"]).map(|_| ())
}

/// Find the space containing the exact terminal address, not a name or pane ID.
pub(crate) fn terminal_space<'a>(ui: &'a Value, terminal: &str) -> Option<&'a Value> {
    ui["spaces"].as_array()?.iter().find(|space| {
        space["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|tab| tab["terminals"].as_array().into_iter().flatten())
            .any(|pane| pane["terminal"] == terminal)
    })
}

pub fn has_terminal(terminal: &str) -> Result<bool, String> {
    let ui = json_command("herdr-app", &["ls"])?;
    Ok(terminal_space(&ui, terminal).is_some())
}

/// Show the pane of `terminal` in the Herdr window. Only when this process
/// runs in a pane of that window, so the person is looking at it: `false`
/// means the caller should reach the terminal another way.
pub fn focus(terminal: &str) -> Result<bool, String> {
    let Ok(own) = std::env::var("HC_TERMINAL_ID") else {
        return Ok(false);
    };
    let Ok(ui) = json_command("herdr-app", &["ls"]) else {
        return Ok(false);
    };
    if terminal_space(&ui, &own).is_none() {
        return Ok(false);
    }
    let Some(space) = terminal_space(&ui, terminal) else {
        return Ok(false);
    };
    let tab = space["tabs"].as_array().into_iter().flatten().find(|tab| {
        tab["terminals"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|pane| pane["terminal"] == terminal)
    });
    let space = space["id"].as_str().ok_or("space omitted its ID")?;
    command("herdr-app", &["do", "space.select", "--id", space])?;
    if let Some(tab) = tab.and_then(|t| t["id"].as_str()) {
        command("herdr-app", &["do", "tab.select", "--id", tab])?;
    }
    command("herdr-app", &["do", "pane.focus", "--terminal", terminal])?;
    Ok(true)
}

// Same qualification as trk-tabs/project.js: nearest tracker within a physical
// primary Git checkout (or the exact non-Git directory), with a real database.
fn project_root(cwd: &str) -> Option<String> {
    let out = Command::new("sh")
        .args([
            "-c",
            r#"
set -eu
export LC_ALL=C GIT_DISCOVERY_ACROSS_FILESYSTEM=1
command -v git >/dev/null 2>&1 || exit 1
cd -P -- "$1"
candidate=$(pwd -P)
if root=$(git rev-parse --show-toplevel 2>&1); then
    git_dir=$(git rev-parse --git-dir) || exit 1
    common_dir=$(git rev-parse --git-common-dir) || exit 1
    git_dir=$(cd -P -- "$git_dir" && pwd -P) || exit 1
    common_dir=$(cd -P -- "$common_dir" && pwd -P) || exit 1
    [ "$git_dir" = "$common_dir" ] || exit 1
    root=$(cd -P -- "$root" && pwd -P) || exit 1
    while [ ! -f "$candidate/.trk/trk.db" ]; do
        [ "$candidate" != "$root" ] || exit 1
        cd -P ..
        candidate=$(pwd -P)
    done
    root=$candidate
else
    [ "$root" = 'fatal: not a git repository (or any of the parent directories): .git' ] || exit 1
    root=$candidate
fi
[ -d "$root/.trk" ] && [ ! -L "$root/.trk" ] || exit 1
[ -f "$root/.trk/trk.db" ] && [ ! -L "$root/.trk/trk.db" ] || exit 1
printf '%s\000' "$root"
"#,
            "trk-project",
            cwd,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let root = String::from_utf8(out.stdout).ok()?;
    let root = root.strip_suffix('\0')?;
    (root.starts_with('/') && !root.contains('\0')).then(|| root.to_owned())
}

/// First live terminal cwd in tab/pane order; creation folder only as fallback.
fn project_location<'a>(space: &'a Value, terminals: &'a [Value]) -> Option<&'a str> {
    space["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|tab| tab["terminals"].as_array().into_iter().flatten())
        .find_map(|pane| {
            let address = pane["terminal"].as_str()?;
            terminals.iter().find_map(|terminal| {
                (terminal["address"] == address && terminal["state"] == "live")
                    .then(|| terminal["cwd"].as_str().filter(|cwd| !cwd.is_empty()))
                    .flatten()
            })
        })
        .or_else(|| space["folder"].as_str().filter(|cwd| !cwd.is_empty()))
}

/// Resolve the dashboard's effective local project, never focus or display name.
fn project_space<'a>(
    ui: &'a Value,
    terminals: &[Value],
    cwd: &str,
    origin: Option<&str>,
) -> Result<Option<&'a str>, String> {
    let root = std::fs::canonicalize(cwd).map_err(|e| e.to_string())?;
    let matches = |space: &&Value| {
        space["machine"].is_null()
            && project_location(space, terminals)
                .and_then(project_root)
                .is_some_and(|path| std::path::Path::new(&path) == root)
    };
    let spaces = ui["spaces"].as_array().ok_or("Herdr omitted its spaces")?;
    if let Some(origin) = origin
        && let Some(space) = spaces.iter().find(|s| s["id"] == origin).filter(matches)
    {
        return space["id"]
            .as_str()
            .map(Some)
            .ok_or("space omitted its ID".into());
    }
    let mut candidates = spaces.iter().filter(matches);
    match (candidates.next(), candidates.next()) {
        (None, _) => Ok(None),
        (Some(space), None) => space["id"]
            .as_str()
            .map(Some)
            .ok_or("space omitted its ID".into()),
        _ => Err(format!(
            "several local Herdr spaces match project {cwd}; launch from the intended project's dashboard"
        )),
    }
}

/// Evidence is determined at the creation boundary, never from error wording.
pub enum LaunchFailure {
    NotLaunched(String),
    Unconfirmed(String),
}

impl From<String> for LaunchFailure {
    fn from(reason: String) -> Self {
        Self::NotLaunched(reason)
    }
}

impl From<&str> for LaunchFailure {
    fn from(reason: &str) -> Self {
        Self::NotLaunched(reason.into())
    }
}

/// Never retry creation: an uncertain reply may already have started the session.
pub fn start(
    title: &str,
    cwd: &str,
    shell_command: &str,
    shared: bool,
    session_dir: &std::path::Path,
) -> Result<(String, Placement), LaunchFailure> {
    let argv = serde_json::to_string(&["sh", "-c", shell_command]).map_err(|e| e.to_string())?;
    let ui;
    let target = if shared {
        ui = json_command("herdr-app", &["ls"])?;
        let live = json_command("hc", &["ls", "--json"])?;
        let terminals = live["terminals"]
            .as_array()
            .ok_or("hc omitted its terminals")?;
        project_space(
            &ui,
            terminals,
            cwd,
            std::env::var("TRK_HERDR_SPACE").ok().as_deref(),
        )?
    } else {
        None
    };
    let project = std::path::Path::new(cwd)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(cwd);
    let created = if let Some(space) = target {
        json_command(
            "herdr-app",
            &[
                "do", "tab.new", "--space", space, "--name", title, "--folder", cwd, "--argv",
                &argv,
            ],
        )
        .map_err(LaunchFailure::Unconfirmed)?
    } else if shared {
        json_command(
            "herdr-app",
            &[
                "do",
                "space.new",
                "--name",
                project,
                "--folder",
                cwd,
                "--tab",
                title,
                "--machine",
                "",
                "--argv",
                &argv,
            ],
        )
        .map_err(LaunchFailure::Unconfirmed)?
    } else {
        json_command(
            "herdr-app",
            &[
                "do",
                "space.new",
                "--name",
                title,
                "--folder",
                cwd,
                "--machine",
                "",
                "--argv",
                &argv,
            ],
        )
        .map_err(LaunchFailure::Unconfirmed)?
    };
    let terminal = created["terminal"].as_str().ok_or_else(|| {
        LaunchFailure::Unconfirmed("creation omitted the terminal address".into())
    })?;
    let space = target
        .or_else(|| created["space"].as_str())
        .ok_or_else(|| LaunchFailure::Unconfirmed("creation omitted the space ID".into()))?;
    let observe = || -> Result<Placement, String> {
        record_session(session_dir, terminal, space, shared)?;
        let shared_tab = if shared {
            Some(
                created["tab"]
                    .as_str()
                    .ok_or("creation omitted the tab ID")?,
            )
        } else {
            None
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let ui = json_command("herdr-app", &["ls"])?;
            if let Some((tab, pane)) = visible_pane(&ui, space, cwd, title, terminal, shared_tab) {
                return Ok(Placement::Visible {
                    space: space.into(),
                    tab: tab.into(),
                    pane: pane.into(),
                });
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "no direct pane for {terminal} observed in intended space {space} and issue tab within 2s; placement is unconfirmed"
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let placement = observe().unwrap_or_else(|reason| Placement::Failed { reason });
    Ok((terminal.into(), placement))
}

#[cfg(test)]
mod tests {
    use super::{project_space, terminal_space, visible_pane};
    use serde_json::json;

    #[test]
    fn herdr_visibility_requires_the_new_space_title_folder_and_direct_pane() {
        let mut ui = json!({"spaces": [
            {"id": "old", "name": "Issue title", "folder": "/wt", "tabs": [
                {"id": "old-tab", "terminals": [{"terminal": "agent", "pane": "p1"}]}
            ]},
            {"id": "new", "name": "Issue title", "folder": "/wt", "tabs": [
                {"id": "tab", "terminals": [{"terminal": "shell", "pane": "p2",
                    "sub_agents": [{"terminal": "agent"}]}]}
            ]}
        ]});
        assert_eq!(
            visible_pane(&ui, "new", "/wt", "Issue title", "agent", None),
            None
        );
        ui["spaces"][1]["tabs"][0]["terminals"] = json!([{"terminal": "agent", "pane": "p3"}]);
        assert_eq!(
            visible_pane(&ui, "new", "/wt", "Issue title", "agent", None),
            Some(("tab", "p3"))
        );
        assert_eq!(
            visible_pane(&ui, "new", "/other", "Issue title", "agent", None),
            None
        );
        assert_eq!(
            visible_pane(&ui, "new", "/wt", "Other title", "agent", None),
            None
        );
    }
    #[test]
    fn terminal_lookup_requires_the_exact_live_address() {
        let ui = json!({"spaces": [{"tabs": [{"terminals": [
            {"terminal": "herdr://space-a/pane-1", "pane": "pane-1"}
        ]}]}]});
        assert!(terminal_space(&ui, "herdr://space-a/pane-1").is_some());
        assert!(terminal_space(&ui, "herdr://space-b/pane-1").is_none());
        assert!(terminal_space(&ui, "pane-1").is_none());
    }

    #[test]
    fn project_resolution_ignores_names_focus_and_remote_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join(".trk")).unwrap();
        std::fs::write(root.join(".trk/trk.db"), "").unwrap();
        let cwd = root.to_str().unwrap();
        let mut ui = json!({"spaces": [
            {"id": "unrelated", "name": "project", "folder": "/other", "active": true},
            {"id": "remote", "folder": cwd, "machine": "server"},
            {"id": "local", "name": "user rename", "folder": cwd, "machine": null}
        ]});
        assert_eq!(project_space(&ui, &[], cwd, None).unwrap(), Some("local"));
        assert_eq!(
            project_space(&ui, &[], cwd, Some("unrelated")).unwrap(),
            Some("local")
        );
        ui["spaces"].as_array_mut().unwrap().remove(2);
        assert_eq!(project_space(&ui, &[], cwd, None).unwrap(), None);
        ui["spaces"].as_array_mut().unwrap().extend([
            json!({"id": "local", "folder": cwd}),
            json!({"id": "second", "folder": cwd}),
        ]);
        assert!(project_space(&ui, &[], cwd, None).is_err());
        assert_eq!(
            project_space(&ui, &[], cwd, Some("second")).unwrap(),
            Some("second")
        );
        assert!(project_space(&ui, &[], cwd, Some("remote")).is_err());
    }

    #[test]
    fn shared_visibility_requires_named_issue_tab_not_project_title() {
        let ui = json!({"spaces": [{"id": "project", "name": "Project", "folder": "/unrelated", "tabs": [
            {"id": "issue-tab", "name": "Issue", "terminals": [{"terminal": "agent", "pane": "pane"}]}
        ]}]});
        assert_eq!(
            visible_pane(
                &ui,
                "project",
                "/project",
                "Issue",
                "agent",
                Some("issue-tab")
            ),
            Some(("issue-tab", "pane"))
        );
        assert_eq!(
            visible_pane(
                &ui,
                "project",
                "/project",
                "Other",
                "agent",
                Some("issue-tab")
            ),
            None
        );
        assert_eq!(
            visible_pane(
                &ui,
                "project",
                "/project",
                "Issue",
                "agent",
                Some("other-tab")
            ),
            None
        );
    }
}
