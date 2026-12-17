//! Only lifecycle events, never a redirect of stdout/stderr or request data.
use std::fmt::Write as _;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use trk_core::Result;

use super::{Mode, socket};
use crate::render::Out;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Event {
    Starting,
    Ready,
    Stopped,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    at: jiff::Timestamp,
    event: Event,
}

pub(super) struct Log(File);

impl Log {
    pub(super) fn open(dir: &Path) -> Result<Self> {
        Ok(Self(socket::private_file(&dir.join("server.log"), true)?))
    }

    pub(super) fn record(&self, event: Event) -> Result<()> {
        let mut line = serde_json::to_vec(&Entry {
            at: jiff::Timestamp::now(),
            event,
        })?;
        line.push(b'\n');
        (&self.0).write_all(&line)?;
        Ok(())
    }
}

pub(super) fn tail(home: &Path) -> Result<Out> {
    let mut entries = Vec::new();
    match socket::directory(home, Mode::Local, false)
        .and_then(|dir| socket::private_file(&dir.join("server.log"), false))
    {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
        Ok(mut file) => {
            const LIMIT: u64 = 32 * 1024;
            file.seek(SeekFrom::Start(
                file.metadata()?.len().saturating_sub(LIMIT),
            ))?;
            let mut buf = Vec::new();
            file.take(LIMIT).read_to_end(&mut buf)?;
            // Reconstruct from the allowlist; never echo arbitrary bytes, even
            // in a corrupt, truncated or older log.
            entries.extend(
                buf.split(|b| *b == b'\n')
                    .filter_map(|line| serde_json::from_slice::<Entry>(line).ok()),
            );
        }
    }
    let mut text = String::new();
    for entry in &entries {
        let event = match entry.event {
            Event::Starting => "starting",
            Event::Ready => "ready",
            Event::Stopped => "stopped",
            Event::Failed => "failed",
        };
        if !text.is_empty() {
            text.push('\n');
        }
        let _ = write!(text, "{} {event}", entry.at);
    }
    Ok(Out::Text(text, serde_json::to_value(entries)?))
}
