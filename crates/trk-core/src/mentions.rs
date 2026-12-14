//! Explicit local references in prose. This never interprets imported paths,
//! changes authored text, or writes links or dependency edges.

use serde::Serialize;

use crate::{Ctx, Result, ops::is_canonical_issue_id};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct IssueMention<'a> {
    /// Half-open UTF-8 byte offsets in the original text, including the `#`.
    pub start: usize,
    pub end: usize,
    pub id: &'a str,
    pub resolved: bool,
}

impl Ctx<'_> {
    /// Recognize standalone `#ID` tokens, optionally wrapped in prose
    /// punctuation. A URL, path, Markdown destination or bare ID is not a
    /// mention. Only exact canonical IDs in this database can resolve.
    pub fn issue_mentions<'a>(&self, text: &'a str) -> Result<Vec<IssueMention<'a>>> {
        let mut mentions = Vec::new();
        let mut offset = 0;
        for token in text.split_inclusive(char::is_whitespace) {
            let trimmed = token.trim_end();
            let word = trimmed.trim_start_matches(['(', '[', '{', '"', '\'', '“', '‘']);
            if let Some(tag) = word.strip_prefix('#') {
                let id = tag.trim_end_matches([
                    ')', ']', '}', '"', '\'', '”', '’', '.', ',', ';', ':', '!', '?',
                ]);
                if is_canonical_issue_id(id) {
                    let start = offset + trimmed.len() - word.len();
                    mentions.push(IssueMention {
                        start,
                        end: start + 1 + id.len(),
                        id,
                        resolved: self.issue_exists(id)?,
                    });
                }
            }
            offset += token.len();
        }
        Ok(mentions)
    }
}
