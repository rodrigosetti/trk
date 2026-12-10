//! Best-effort labels for the explicitly launched dashboard, never terminal titles.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const MAX_CALLS: usize = 24;
const MAX_OTHER_PANES: usize = 16;
const REQUEST_TIMEOUT: &str = "150ms";
const REFRESH_BUDGET: Duration = Duration::from_millis(600);

struct Rex {
    endpoint: String,
}

/// A refresh has a fixed request and time budget, even in a very large session.
struct Requests<'a> {
    rex: &'a Rex,
    remaining: usize,
    deadline: Instant,
}

impl Rex {
    fn requests(&self) -> Requests<'_> {
        Requests {
            rex: self,
            remaining: MAX_CALLS,
            deadline: Instant::now() + REFRESH_BUDGET,
        }
    }
}

impl Requests<'_> {
    fn command(&mut self, args: &[&str]) -> Option<Value> {
        if self.remaining == 0 || Instant::now() >= self.deadline {
            return None;
        }
        self.remaining -= 1;
        let mut command = Command::new("rex");
        command
            .args([
                "--server",
                &self.rex.endpoint,
                "--autostart=false",
                "--timeout",
                REQUEST_TIMEOUT,
            ])
            .env_remove("REX_SERVER")
            .env_remove("REX_BLOCK")
            .env_remove("REX_CLIENT");
        output(&mut command, args)
    }

    fn call(&mut self, method: &str, args: Value) -> Option<Value> {
        self.command(&["api", "call", method, &args.to_string()])
    }

    fn view(&mut self, session: &str) -> Option<Value> {
        let view = self.call("session.view", json!({ "session_id": session }))?;
        (view["session_id"].as_str() == Some(session)).then_some(view)
    }

    fn resolve_session(&mut self, block: &str) -> Option<String> {
        let reply = self.call(
            "target.resolve",
            json!({ "kinds": ["block"], "queries": [block] }),
        )?;
        let result = reply["results"].as_array()?.first()?;
        if result["query"] != block
            || result["status"] != "resolved"
            || result["target"]["kind"] != "block"
            || result["target"]["block_id"] != block
        {
            return None;
        }
        id(&result["target"], "session_id", "session").map(str::to_owned)
    }

    fn window_view(&mut self, session: &str, window: &str) -> Option<Value> {
        if let Some(view) = self.view(session)
            && find_window(&view, window).is_some()
        {
            return Some(view);
        }
        // A user can move a tab to another session without changing its ID.
        let reply = self.call(
            "target.resolve",
            json!({ "kinds": ["window"], "queries": [window] }),
        )?;
        let result = reply["results"].as_array()?.first()?;
        if result["query"] != window
            || result["status"] != "resolved"
            || result["target"]["kind"] != "window"
            || result["target"]["window_id"] != window
        {
            return None;
        }
        self.view(id(&result["target"], "session_id", "session")?)
    }
}

fn output(command: &mut Command, args: &[&str]) -> Option<Value> {
    let result = command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    result
        .status
        .success()
        .then(|| serde_json::from_slice(&result.stdout).ok())?
}

fn full_id(value: &str, kind: &str) -> bool {
    value
        .strip_prefix(kind)
        .and_then(|value| value.strip_prefix(':'))
        .is_some_and(|value| value.len() == 36 && uuid::Uuid::parse_str(value).is_ok())
}

fn id<'a>(value: &'a Value, key: &str, kind: &str) -> Option<&'a str> {
    value[key].as_str().filter(|value| full_id(value, kind))
}

#[derive(Default)]
struct Label {
    owned: Option<Owned>,
    preserved: bool,
}

struct Owned {
    original: String,
    applied: String,
    // A request can reach Rex even when its reply is lost.
    pending: Option<String>,
}

impl Label {
    fn observe(&mut self, current: &str) {
        if let Some(owned) = &mut self.owned {
            if owned.pending.as_deref() == Some(current) {
                owned.applied = owned.pending.take().unwrap();
            } else if owned.applied == current {
                owned.pending = None;
            } else {
                self.owned = None;
                self.preserved = true;
            }
        }
    }

    fn plan(&mut self, current: &str, default: &str, desired: &str) -> bool {
        self.observe(current);
        if self.preserved {
            return false;
        }
        if let Some(owned) = &mut self.owned {
            if current == desired {
                return false;
            }
            owned.pending = Some(desired.to_owned());
        } else {
            if current != default {
                self.preserved = true;
                return false;
            }
            if current == desired {
                return false;
            }
            self.owned = Some(Owned {
                original: current.to_owned(),
                applied: desired.to_owned(),
                pending: None,
            });
        }
        true
    }

    fn restore(&mut self, current: &str) -> Option<&str> {
        self.observe(current);
        self.owned.as_ref().map(|owned| owned.original.as_str())
    }
}

struct WindowLabel {
    session: String,
    window: String,
    label: Label,
}

pub(super) struct Presentation {
    rex: Rex,
    root: PathBuf,
    mixed_label: String,
    host: String,
    session: String,
    block: String,
    pane: Label,
    window: Option<WindowLabel>,
    preserved_windows: HashSet<String>,
}

/// Discover only our inherited, full block ID; a focused/default pane is never safe.
pub(super) fn start(root: &Path, project: &str) -> Option<Presentation> {
    let block = std::env::var("REX_BLOCK").ok()?;
    if !full_id(&block, "block") {
        return None;
    }
    // Discovery must retain the inherited endpoint and block context. Only later
    // requests remove that context and use the exact endpoint whoami attested.
    let identity = output(
        &mut Command::new("rex"),
        &[
            "--autostart=false",
            "--timeout",
            "300ms",
            "whoami",
            "--json",
        ],
    )?;
    if identity["block_id"].as_str() != Some(block.as_str()) {
        return None;
    }
    let endpoint = identity["endpoint"].as_str().filter(|s| !s.is_empty())?;
    let host = identity["host_id"].as_str().filter(|s| !s.is_empty())?;
    let session = id(&identity, "session_id", "session")?;
    let root = root.canonicalize().ok()?;
    let mixed_label = format!("trk · {project}");
    // Rex rejects control characters and labels longer than 128 characters.
    if mixed_label.chars().count() > 128 || mixed_label.chars().any(char::is_control) {
        return None;
    }
    let presentation = Presentation {
        rex: Rex {
            endpoint: endpoint.to_owned(),
        },
        root,
        mixed_label,
        host: host.to_owned(),
        session: session.to_owned(),
        block,
        pane: Label::default(),
        window: None,
        preserved_windows: HashSet::new(),
    };
    Some(presentation)
}

impl Presentation {
    /// The dashboard calls this on its existing two-second snapshot refresh.
    pub(super) fn refresh(&mut self) {
        self.update(false);
    }

    fn update(&mut self, restoring: bool) {
        let mut requests = self.rex.requests();
        let mut view = requests.view(&self.session);
        if view
            .as_ref()
            .and_then(|view| locate(view, &self.block))
            .is_none()
        {
            if let Some(session) = requests.resolve_session(&self.block) {
                self.session = session;
                view = requests.view(&self.session);
            } else {
                view = None;
            }
        }
        let location = view.as_ref().and_then(|view| locate(view, &self.block));
        if let Some((_, block)) = location
            && let Some(label) = block["label"].as_str()
        {
            self.pane.observe(label);
        }

        // Restore the old tab when split/shared, when the pane moves out, or on
        // exit. Observe its current label before every restoration.
        if let Some(mut window) = self.window.take() {
            let same = location.is_some_and(|(current, _)| {
                current["window_id"].as_str() == Some(window.window.as_str())
            });
            let keep = !restoring
                && !self.pane.preserved
                && same
                && location.is_some_and(|(w, _)| sole_block(w));
            let old_view;
            let observed = if let Some(view) = &view
                && find_window(view, &window.window).is_some()
            {
                Some(view)
            } else {
                old_view = requests.window_view(&window.session, &window.window);
                old_view.as_ref()
            };
            if let Some(observed) = observed
                && let Some(current) = find_window(observed, &window.window)
                && let Some(label) = current["label"].as_str()
                && let Some(session) = id(observed, "session_id", "session")
            {
                window.session = session.to_owned();
                window.label.observe(label);
                if window.label.preserved {
                    self.preserved_windows.insert(window.window.clone());
                } else if keep {
                    self.window = Some(window);
                } else if let Some(original) = window.label.restore(label) {
                    let restored = requests.call("session.set_window_label", json!({
                        "session_id": session, "window_id": window.window, "label": original,
                    })).is_some();
                    if !restored {
                        self.window = Some(window);
                    }
                }
            } else {
                // Keep ownership across a transient read error, but never write
                // an unobserved label or accumulate more owned windows.
                self.window = Some(window);
            }
        }

        let Some((window, block)) = location else {
            return;
        };
        let Some(current_pane) = block["label"].as_str() else {
            return;
        };
        if restoring {
            if let Some(original) = self.pane.restore(current_pane) {
                requests.call(
                    "session.set_block_label",
                    json!({
                        "session_id": self.session, "block_id": self.block, "label": original,
                    }),
                );
            }
            return;
        }

        let project_only = project_only(
            &mut requests,
            view.as_ref().unwrap(),
            &self.block,
            &self.host,
            &self.root,
        );
        let desired = if project_only {
            "Dashboard"
        } else {
            &self.mixed_label
        };
        if self.pane.plan(current_pane, "shell", desired) {
            requests.call(
                "session.set_block_label",
                json!({
                    "session_id": self.session, "block_id": self.block, "label": desired,
                }),
            );
        }

        let Some(window_id) = id(window, "window_id", "window") else {
            return;
        };
        let Some(current_window) = window["label"].as_str() else {
            return;
        };
        if self.pane.preserved || !sole_block(window) || self.preserved_windows.contains(window_id)
        {
            return;
        }
        if self.window.is_none() {
            self.window = Some(WindowLabel {
                session: self.session.clone(),
                window: window_id.to_owned(),
                label: Label::default(),
            });
        }
        let owned = self.window.as_mut().unwrap();
        if owned.window != window_id {
            return;
        }
        let default = format!("Window {}", &window_id[window_id.len() - 8..]);
        if owned.label.plan(current_window, &default, desired) {
            requests.call(
                "session.set_window_label",
                json!({
                    "session_id": self.session, "window_id": window_id, "label": desired,
                }),
            );
        }
        if owned.label.preserved {
            self.preserved_windows.insert(window_id.to_owned());
            self.window = None;
        }
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        self.update(true);
    }
}

fn windows(view: &Value) -> impl Iterator<Item = &Value> {
    view["windows"].as_array().into_iter().flatten()
}

fn blocks(window: &Value) -> impl Iterator<Item = &Value> {
    window["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
}

fn find_window<'a>(view: &'a Value, window: &str) -> Option<&'a Value> {
    windows(view).find(|candidate| candidate["window_id"].as_str() == Some(window))
}

fn locate<'a>(view: &'a Value, block: &str) -> Option<(&'a Value, &'a Value)> {
    windows(view).find_map(|window| {
        blocks(window)
            .find(|candidate| candidate["block_id"].as_str() == Some(block))
            .map(|block| (window, block))
    })
}

fn sole_block(window: &Value) -> bool {
    // Floating and minimized layers count too; zoom does not make a split sole.
    blocks(window).count() == 1
}

fn project_only(
    requests: &mut Requests<'_>,
    view: &Value,
    own: &str,
    host: &str,
    root: &Path,
) -> bool {
    let Some(session) = id(view, "session_id", "session") else {
        return false;
    };
    let others = || {
        windows(view)
            .flat_map(blocks)
            .filter(|block| block["block_id"] != own)
    };
    if others().count() > MAX_OTHER_PANES {
        return false;
    }
    for block in others() {
        if block["host_id"].as_str() != Some(host) {
            return false;
        }
        let Some(block) = id(block, "block_id", "block") else {
            return false;
        };
        let Some(reply) = requests.command(&["block", "call", "-s", session, "-b", block, "pwd"])
        else {
            return false;
        };
        let Some(path) = reply["pwd"].as_str().and_then(reported_path) else {
            return false;
        };
        // Resolve symlinks and '..' before the component-aware containment test.
        let Ok(path) = path.canonicalize() else {
            return false;
        };
        if !path.starts_with(root) {
            return false;
        }
    }
    true
}

fn reported_path(pwd: &str) -> Option<PathBuf> {
    let path = if let Some(url) = pwd.strip_prefix("file://") {
        let slash = url.find('/')?;
        let authority = &url[..slash];
        if authority.contains(['@', ':', '?', '#']) {
            return None;
        }
        let encoded = &url[slash..];
        if encoded.contains(['?', '#']) {
            return None;
        }
        let mut decoded = Vec::with_capacity(encoded.len());
        let mut bytes = encoded.bytes();
        while let Some(byte) = bytes.next() {
            decoded.push(if byte == b'%' {
                let high = char::from(bytes.next()?).to_digit(16)? as u8;
                let low = char::from(bytes.next()?).to_digit(16)? as u8;
                high * 16 + low
            } else {
                byte
            });
        }
        PathBuf::from(String::from_utf8(decoded).ok()?)
    } else {
        PathBuf::from(pwd)
    };
    (path.is_absolute()
        && !path
            .as_os_str()
            .to_string_lossy()
            .chars()
            .any(char::is_control))
    .then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_labels_are_never_claimed() {
        let mut label = Label::default();
        assert!(!label.plan("My shell", "shell", "Dashboard"));
        assert!(!label.plan("shell", "shell", "Dashboard"));
        assert!(label.restore("My shell").is_none());
    }

    #[test]
    fn user_rename_relinquishes_ownership_permanently() {
        let mut label = Label::default();
        assert!(label.plan("shell", "shell", "Dashboard"));
        assert!(!label.plan("Review", "shell", "trk · project"));
        assert!(label.restore("Dashboard").is_none());
        assert!(!label.plan("shell", "shell", "Dashboard"));
    }

    #[test]
    fn labels_restore_only_our_observed_value() {
        let mut label = Label::default();
        assert!(label.plan("shell", "shell", "Dashboard"));
        assert!(label.plan("Dashboard", "shell", "trk · project"));
        assert_eq!(label.restore("trk · project"), Some("shell"));
        assert!(label.restore("User name").is_none());
    }

    #[test]
    fn lost_update_reply_does_not_lose_previous_label_ownership() {
        let mut label = Label::default();
        assert!(label.plan("shell", "shell", "Dashboard"));
        assert!(label.plan("Dashboard", "shell", "trk · project"));
        assert_eq!(label.restore("Dashboard"), Some("shell"));
    }

    #[test]
    fn floating_and_minimized_blocks_make_a_window_shared() {
        let view = json!({"windows": [{"window_id": "window:test", "layers": [
            {"kind": "tiled", "blocks": [{"block_id": "block:dashboard"}]},
            {"kind": "floating", "state": "minimized", "blocks": [{"block_id": "block:other"}]},
        ]}]});
        let (window, _) = locate(&view, "block:dashboard").unwrap();
        assert!(!sole_block(window));
        assert!(locate(&view, "block:other").is_some());
    }

    #[test]
    fn reported_directories_accept_paths_and_osc7_urls_not_unknown_values() {
        assert_eq!(
            reported_path("/work/project"),
            Some(PathBuf::from("/work/project"))
        );
        assert_eq!(
            reported_path("file://my-host/work/a%20b"),
            Some(PathBuf::from("/work/a b"))
        );
        assert_eq!(
            reported_path("file:///work/a%23b"),
            Some(PathBuf::from("/work/a#b"))
        );
        for invalid in [
            "",
            "relative",
            "https://host/work",
            "file:///work/%xx",
            "file:///work/%00",
            "file:///work?query",
        ] {
            assert!(reported_path(invalid).is_none(), "{invalid}");
        }
        assert!(!Path::new("/work/project-other").starts_with("/work/project"));
    }
}
