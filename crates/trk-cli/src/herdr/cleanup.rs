//! Cleanup uses recorded launch ownership, never a terminal's display name.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use trk_core::error::{Code, Error, Result};
use trk_core::model::Claim;

use crate::env::Env;
use crate::gc::Resource;

use super::{command, json_command};

#[derive(Deserialize, Serialize)]
struct Session<T = String> {
    terminal: T,
    space: T,
    shared: bool,
}

pub(crate) fn record_session(
    session_dir: &Path,
    terminal: &str,
    space: &str,
    shared: bool,
) -> std::result::Result<(), String> {
    let session = Session {
        terminal,
        space,
        shared,
    };
    let bytes = serde_json::to_vec(&session).map_err(|error| error.to_string())?;
    std::fs::write(session_dir.join("herdr-session.json"), bytes)
        .map_err(|error| format!("cannot record Herdr session: {error}"))
}

#[derive(Clone, Copy)]
enum SessionUse {
    Label,
    Cleanup,
}

fn recorded(
    env: &Env,
    claim: &Claim,
    purpose: SessionUse,
) -> std::result::Result<Option<Session>, String> {
    let Some((harness, session)) = claim
        .actor
        .strip_prefix("agent:")
        .and_then(|actor| actor.split_once(':'))
    else {
        return Ok(None);
    };
    if harness.is_empty() || uuid::Uuid::parse_str(session).is_err() {
        return Ok(None);
    }
    // Pre-run metadata can distinguish a shared tab from a dedicated
    // space for labeling. Only a matching run may authorize cleanup.
    match claim.run_id.as_deref() {
        Some(id) if id == session => {}
        None if matches!(purpose, SessionUse::Label) => {}
        _ => return Ok(None),
    }
    let directory = env.loc.home.sessions_dir().join(session);
    let path = directory.join("herdr-session.json");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read Herdr session metadata: {error}")),
    };
    let root = env
        .loc
        .home
        .dir
        .canonicalize()
        .map_err(|error| error.to_string())?
        .join("sessions");
    let directory = directory
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !metadata.is_file() || directory != root.join(session) {
        return Err(format!(
            "Herdr session metadata is not a regular file inside {}",
            root.display()
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let session: Session = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid Herdr session metadata: {error}"))?;
    if session.terminal.is_empty()
        || session.space.is_empty()
        || claim.terminal.as_deref() != Some(session.terminal.as_str())
    {
        return Err("Herdr session metadata does not match the claim's exact terminal".into());
    }
    Ok(Some(session))
}

fn historical_dedicated(env: &Env, claim: &Claim) -> bool {
    let (Some(id), Some(path)) = (&claim.run_id, &claim.worktree) else {
        return false;
    };
    env.store()
        .and_then(|store| store.read(None, |c| c.run_record(id)))
        .is_ok_and(|run| {
            run.branch.is_some()
                && run.worktree.as_ref() == Some(path)
                && run.checkout.is_some_and(|repo| path != &repo.primary_root)
        })
}

struct Location<'a> {
    space: &'a Value,
    tab: &'a Value,
    pane: &'a Value,
}

fn location<'a>(
    ui: &'a Value,
    terminal: &str,
) -> std::result::Result<Option<Location<'a>>, String> {
    let spaces = ui["spaces"]
        .as_array()
        .ok_or("Herdr inventory omitted its spaces")?;
    let mut found = None;
    for space in spaces {
        for tab in space["tabs"]
            .as_array()
            .ok_or("Herdr space omitted its tabs")?
        {
            for pane in tab["terminals"]
                .as_array()
                .ok_or("Herdr tab omitted its terminals")?
            {
                if pane["terminal"].as_str() == Some(terminal) {
                    if found.is_some() {
                        return Err("terminal appears in multiple Herdr locations".into());
                    }
                    found = Some(Location { space, tab, pane });
                }
            }
        }
    }
    Ok(found)
}

fn space_id<'a>(
    location: &Location<'a>,
    recorded: Option<&Session>,
) -> std::result::Result<&'a str, String> {
    let id = location.space["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Herdr space omitted its ID")?;
    if !location.space.get("machine").is_none_or(Value::is_null) {
        return Err("terminal belongs to a remote Herdr machine".into());
    }
    if recorded.is_some_and(|session| session.space != id) {
        return Err("Herdr session metadata does not match the terminal's exact space".into());
    }
    Ok(id)
}

pub(crate) fn close_session(
    env: &Env,
    claim: &Claim,
    protected: &[String],
    dry_run: bool,
    closed_spaces: &mut BTreeSet<String>,
) -> Result<Resource> {
    let Some(terminal) = claim.terminal.as_deref() else {
        return Ok(Resource::new("skipped", "claim has no terminal"));
    };
    let recorded = match recorded(env, claim, SessionUse::Cleanup) {
        Ok(recorded) => recorded,
        Err(reason) => return Ok(Resource::new("skipped", reason)),
    };
    let ui = match json_command("herdr-app", &["ls"]) {
        Ok(ui) => ui,
        Err(reason) => {
            return Ok(Resource::new(
                "skipped",
                format!("Herdr unavailable: {reason}"),
            ));
        }
    };
    let location = match location(&ui, terminal) {
        Ok(Some(location)) => location,
        Ok(None) => return Ok(Resource::new("absent", "terminal is already gone")),
        Err(reason) => return Ok(Resource::new("skipped", reason)),
    };
    let id = match space_id(&location, recorded.as_ref()) {
        Ok(id) => id,
        Err(reason) => return Ok(Resource::new("skipped", reason)),
    };
    let shared = match &recorded {
        Some(session) => session.shared,
        None if historical_dedicated(env, claim) => false,
        None => {
            return Ok(Resource::new(
                "skipped",
                "no recorded ownership of this worktreeless Herdr session",
            )
            .in_space(id));
        }
    };
    let own = std::env::var("HC_TERMINAL_ID").ok();
    if shared {
        if own.as_deref() == Some(terminal) {
            return Ok(Resource::new("skipped", "pane contains the current terminal").in_space(id));
        }
        if protected.iter().any(|active| active == terminal) {
            return Ok(Resource::new(
                "skipped",
                "pane contains another issue's active or waiting terminal",
            )
            .in_space(id));
        }
        let Some(pane) = location.pane["pane"]
            .as_str()
            .filter(|pane| !pane.is_empty())
        else {
            return Ok(
                Resource::new("skipped", "Herdr terminal omitted its direct pane ID").in_space(id),
            );
        };
        if location.space["tabs"]
            .as_array()
            .is_some_and(|tabs| tabs.len() == 1)
            && location.tab["terminals"]
                .as_array()
                .is_some_and(|terminals| terminals.len() == 1)
        {
            return Ok(Resource::new(
                "skipped",
                "removing the last pane of the last tab could close the shared project space",
            )
            .in_space(id));
        }
        let occurrences = ui["spaces"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|space| space["tabs"].as_array().into_iter().flatten())
            .flat_map(|tab| tab["terminals"].as_array().into_iter().flatten())
            .filter(|terminal| terminal["pane"].as_str() == Some(pane))
            .count();
        if occurrences != 1 {
            return Ok(Resource::new(
                "skipped",
                "direct pane ID appears in multiple Herdr locations",
            )
            .in_space(id));
        }
        if !dry_run {
            command("herdr-app", &["do", "pane.close", "--pane", pane])
                .map_err(|reason| Error::new(Code::InvalidState, reason))?;
        }
        return Ok(Resource::new(
            "removed",
            format!(
                "{} pane {pane} containing terminal {terminal}",
                if dry_run { "would remove" } else { "removed" }
            ),
        )
        .in_space(id));
    }
    if closed_spaces.contains(id) {
        return Ok(Resource::new("absent", "space already handled").in_space(id));
    }
    // Dedicated spaces retain the historical whole-space protection gates.
    let contains = |address: &str| -> bool {
        match self::location(&ui, address) {
            Ok(Some(other)) => other.space == location.space,
            Ok(None) => false,
            Err(_) => true,
        }
    };
    if own.as_deref().is_some_and(contains) {
        return Ok(Resource::new("skipped", "space contains the current terminal").in_space(id));
    }
    if protected.iter().any(|address| contains(address)) {
        return Ok(Resource::new(
            "skipped",
            "space contains another issue's active or waiting terminal",
        )
        .in_space(id));
    }
    if !dry_run {
        command(
            "herdr-app",
            &["do", "space.close", "--id", id, "--confirmed", "true"],
        )
        .map_err(|reason| Error::new(Code::InvalidState, reason))?;
    }
    closed_spaces.insert(id.to_owned());
    Ok(Resource::new(
        "removed",
        format!(
            "{} space {id} containing terminal {terminal}",
            if dry_run { "would remove" } else { "removed" }
        ),
    )
    .in_space(id))
}

// A pre-run claim can identify a dedicated space for labeling, but is
// never, by itself, authority to close that space.
fn dedicated_for_label(env: &Env, claim: &Claim) -> bool {
    if claim.run_id.is_some() {
        return historical_dedicated(env, claim);
    }
    let Some(path) = claim.worktree.as_deref().map(Path::new) else {
        return false;
    };
    if !path.is_absolute() || !path.join(".git").is_file() {
        return false;
    }
    let Ok(Some(repo)) = env.store().and_then(|store| {
        store.read(None, |c| {
            c.issue(&claim.issue_id)?
                .repository_id
                .as_deref()
                .map(|id| c.repository(id))
                .transpose()
        })
    }) else {
        return false;
    };
    path.canonicalize().is_ok_and(|root| {
        root != Path::new(&repo.checkout.primary_root)
            && trk_core::repository::Checkout::discover(&root)
                .is_ok_and(|found| found == repo.checkout)
    })
}

pub(crate) fn mark_closed(env: &Env, claim: &Claim) -> std::result::Result<(), String> {
    let Some(terminal) = claim.terminal.as_deref() else {
        return Ok(());
    };
    let recorded = recorded(env, claim, SessionUse::Label)?;
    let ui = json_command("herdr-app", &["ls"])?;
    let Some(location) = location(&ui, terminal)? else {
        return Ok(());
    };
    space_id(&location, recorded.as_ref())?;
    let shared = recorded.as_ref().map_or_else(
        || !dedicated_for_label(env, claim),
        |session| session.shared,
    );
    let (target, operation) = if shared {
        (location.tab, "tab.rename")
    } else {
        (location.space, "space.rename")
    };
    let id = target["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Herdr rename target omitted its ID")?;
    if shared {
        let occurrences = ui["spaces"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|space| space["tabs"].as_array().into_iter().flatten())
            .filter(|tab| tab["id"].as_str() == Some(id))
            .count();
        if occurrences != 1 {
            return Err("tab ID appears in multiple Herdr locations".into());
        }
    }
    let name = target["name"]
        .as_str()
        .ok_or("Herdr rename target omitted its name")?;
    let title = name.trim_end_matches(" [closed]");
    let prefixed;
    let closed_name = if title.starts_with("[closed] ") {
        title
    } else {
        prefixed = format!("[closed] {title}");
        &prefixed
    };
    if closed_name != name {
        command(
            "herdr-app",
            &["do", operation, "--id", id, "--name", closed_name],
        )?;
    }
    Ok(())
}
