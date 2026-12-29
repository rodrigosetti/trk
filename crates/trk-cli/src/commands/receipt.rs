use std::borrow::Cow;

use serde_json::Value;
use trk_app::tracking::issues::Read;

use crate::env::Env;
use crate::render::{Format, Out, Renderer};
use crate::server;

#[derive(Clone, Copy)]
pub(super) struct Receipt<'a> {
    pub(super) renderer: &'a Renderer,
    pub(super) full: bool,
}

impl Receipt<'_> {
    pub(super) fn pretty(self) -> bool {
        self.renderer.format == Format::Pretty
    }

    pub(super) fn issue(self, data: Value, action: &str, outcome: &str) -> Out {
        if !self.pretty() {
            return Out::Data(data);
        }
        let text = self.text(&data, action, outcome);
        Out::Text(text, data)
    }

    pub(super) fn text(self, issue: &Value, action: &str, outcome: &str) -> String {
        let id = issue["id"].as_str().unwrap_or_default();
        let mut text = self.line(id, issue["title"].as_str(), action, outcome);
        if self.full {
            text.push_str("\n\n");
            text.push_str(&self.renderer.issue(issue));
        }
        text
    }

    /// The mutation is already committed. A display lookup cannot turn it into
    /// a failed command or change the machine-readable response.
    pub(super) fn related(
        self,
        env: &Env,
        data: Value,
        id: &str,
        action: &str,
        outcome: &str,
    ) -> Out {
        if !self.pretty() {
            return Out::Data(data);
        }
        let text = match server::read::<Value>(
            env,
            Read::MutationIssue {
                id: id.to_owned(),
                full: self.full,
            },
        ) {
            Ok(issue) => self.text(&issue, action, outcome),
            Err(error) => {
                eprintln!("warning: could not load details for #{id}: {error}");
                self.line(id, None, action, outcome)
            }
        };
        Out::Text(text, data)
    }

    fn line(self, id: &str, title: Option<&str>, action: &str, outcome: &str) -> String {
        let id = self.renderer.issue_id(&format!("#{id}"));
        let title = single_line(title.unwrap_or("title unavailable"));
        let outcome = single_line(outcome);
        format!("{action} {id} — {title} ({outcome}).")
    }
}

fn single_line(text: &str) -> Cow<'_, str> {
    let separator = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if text.contains(separator) {
        Cow::Owned(text.replace(separator, " "))
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn lease(claim: &Value) -> Cow<'_, str> {
    claim["lease_until"]
        .as_str()
        .map_or(Cow::Borrowed("no lease expiry"), |until| {
            Cow::Owned(format!("lease until {until}"))
        })
}
