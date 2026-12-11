//! Rex-only presentation of actionable state; never changes tracker state.
use std::collections::BTreeSet;
use std::io::Write;

use trk_core::State;
use trk_core::dashboard::{Dashboard, Group, QueueStatus};
use trk_core::waits::WaitPayload;

#[derive(Default)]
pub(super) struct Attention {
    pub summary: String,
    pub issues: BTreeSet<String>,
}

impl Attention {
    pub fn project(snapshot: &Dashboard) -> Self {
        let mut attention = Self::default();
        let mut decisions = 0;
        let mut repairs = 0;
        let mut landings = 0;
        let mut checks = 0;
        let down = snapshot.queue.status == QueueStatus::Down;
        for issue in &snapshot.issues {
            let payload = issue
                .waiting
                .as_ref()
                .and_then(|w| w.accepted.as_ref())
                .map(|w| &w.payload);
            let manual = matches!(payload, Some(WaitPayload::Manual));
            let stranded = down && matches!(payload, Some(WaitPayload::Gated { .. }));
            // A wake budget is not itself a request for intervention while a
            // healthy gate is pending. All other core attention reasons are actionable.
            let repair = issue.group == Group::Attention
                && !manual
                && (issue.state != State::Waiting
                    || issue
                        .attention
                        .iter()
                        .any(|reason| !reason.starts_with("wake cap reached;")));
            if manual {
                decisions += 1;
            } else if stranded {
                if let Some(WaitPayload::Gated { gate }) = payload
                    && matches!(
                        gate.gate.as_str(),
                        "local-merged"
                            | "std.gates.local-merged"
                            | "pr-merged"
                            | "std.gates.pr-merged"
                    )
                {
                    landings += 1;
                } else {
                    checks += 1;
                }
            } else if repair {
                repairs += 1;
            }
            if manual || stranded || repair {
                attention.issues.insert(issue.id.clone());
            }
        }
        let mut parts = Vec::new();
        if decisions > 0 {
            parts.push(format!(
                "{decisions} decision{} needed",
                if decisions == 1 { "" } else { "s" }
            ));
        }
        if landings > 0 {
            parts.push(format!(
                "Merge queue down · {landings} change{} waiting",
                if landings == 1 { "" } else { "s" }
            ));
        }
        if checks > 0 {
            parts.push(format!(
                "Waiting queue down · {checks} check{} waiting",
                if checks == 1 { "" } else { "s" }
            ));
        }
        if repairs > 0 {
            parts.push(format!(
                "{repairs} issue{} need{} attention",
                if repairs == 1 { "" } else { "s" },
                if repairs == 1 { "s" } else { "" }
            ));
        }
        attention.summary = parts.join(" · ");
        attention
    }
}

/// A private record, not the terminal root: never clear another program's status.
#[derive(Default)]
pub(super) struct Reporter {
    last: Option<String>,
}

impl Reporter {
    pub fn update(&mut self, output: &mut impl Write, summary: &str) -> std::io::Result<()> {
        if self.last.as_deref() == Some(summary) {
            return Ok(());
        }
        if summary.is_empty() {
            output.write_all(b"\x1b]7501;id=trk-dashboard:app=trk:state=idle\x1b\\")?;
        } else {
            write!(
                output,
                "\x1b]7501;id=trk-dashboard:app=trk:state=blocked:kind=question:msg={}\x1b\\",
                data_encoding::BASE64.encode(summary.as_bytes())
            )?;
        }
        output.flush()?;
        self.last = Some(summary.to_owned());
        Ok(())
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if self.last.is_some() {
            let mut output = std::io::stdout().lock();
            let _ = output.write_all(b"\x1b]7501;id=trk-dashboard:state=clear\x1b\\");
            let _ = output.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_persists_on_view_and_clears_on_resolution_without_root_reset() {
        let mut reporter = Reporter::default();
        let mut bytes = Vec::new();
        reporter.update(&mut bytes, "2 decisions needed").unwrap();
        let report = String::from_utf8(bytes.clone()).unwrap();
        assert!(report.contains("state=blocked:kind=question"));
        assert!(report.contains(&data_encoding::BASE64.encode(b"2 decisions needed")));
        reporter.update(&mut bytes, "2 decisions needed").unwrap();
        assert_eq!(bytes, report.as_bytes());
        reporter.update(&mut bytes, "").unwrap();
        assert!(bytes.ends_with(b"id=trk-dashboard:app=trk:state=idle\x1b\\"));
        // Avoid stdout side effects in this pure encoding test.
        reporter.last = None;
    }
}
