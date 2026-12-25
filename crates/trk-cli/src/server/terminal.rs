//! Only the invoking terminal can supply the controlling TTY, process group,
//! watch output and restart PID. Replace the CLI with an isolated executor;
//! never pass its environment or argv to the listener. The executor consumes
//! the exact service reservation before it can contact a launcher or run a gate.
use std::io::Seek;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::Command;

use serde::{Deserialize, Serialize};
use trk_app::tracking::{Caller, runtime::Action};
use trk_core::Result;
use uuid::Uuid;

use crate::check::CheckView;
use crate::env::Env;
use crate::render::{Out, Renderer};

const HANDOFF: &str = "_TRK_TERMINAL_EXECUTOR";

#[derive(Serialize, Deserialize)]
pub(super) struct Ticket {
    pub executor: Uuid,
    pub generation: Option<trk_core::identity::AuthorityGeneration>,
}

pub(crate) fn required(action: &Action) -> bool {
    match action {
        Action::Attach { .. } | Action::StopQueue { .. } => true,
        Action::Check { dry_run, watch, .. } => !dry_run || watch.is_some(),
        Action::Launch(spec) => spec.foreground && !spec.print,
        _ => false,
    }
}

pub(super) fn handoff(
    env: &Env,
    caller: &Caller,
    action: &Action,
    key: Uuid,
    completed: &[CheckView],
) -> Result<Out> {
    let mut file = tempfile::tempfile()?;
    serde_json::to_writer(&file, &(caller, action, key, completed))?;
    file.rewind()?;
    let fd = file.as_raw_fd();
    let mut command = Command::new(std::env::current_exe()?);
    // Preserve the local invocation for a queue binary upgrade. No argument
    // from this process is used to select or populate the reserved action.
    command
        .args(std::env::args_os().skip(1))
        .env("TRK_HOME", &env.loc.home.dir)
        .env(HANDOFF, format!("{}:{fd}", std::process::id()));
    // Transfer just this anonymous file across exec. No other children run here.
    rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty()).map_err(std::io::Error::from)?;
    Err(command.exec().into())
}

pub(crate) fn take(renderer: &Renderer) -> Option<Result<Out>> {
    let value = std::env::var(HANDOFF).ok()?;
    let (pid, fd) = value.split_once(':')?;
    if pid.parse::<u32>().ok()? != std::process::id() {
        return None;
    }
    #[allow(
        unsafe_code,
        reason = "consume the private terminal executor marker before dispatch"
    )]
    // SAFETY: before starting any threads; a queue restart must get fresh
    // admission rather than consuming this descriptor again.
    unsafe {
        std::env::remove_var(HANDOFF);
    };
    Some((|| {
        let fd = fd
            .parse::<i32>()
            .ok()
            .filter(|n| *n >= 3)
            .ok_or_else(|| trk_core::error::bad_args("invalid executor descriptor"))?;
        let file = crate::check::inherited_file(fd)?;
        let (caller, action, key, completed): (Caller, Action, Uuid, Vec<CheckView>) =
            serde_json::from_reader(file)?;
        let result = crate::commands::tracking::terminal(caller, action, key, completed, renderer)?;
        Ok(super::client::tracking::output(result))
    })())
}
