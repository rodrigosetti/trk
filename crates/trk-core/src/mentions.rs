//! Read-only prose references. Paths are ledger keys, never filesystem lookups.

use serde::Serialize;

use crate::{Code, Ctx, Error, Result, ops::is_canonical_issue_id};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct IssueMention<'a> {
    /// Half-open UTF-8 byte offsets in the original text, including the `#`.
    pub start: usize,
    pub end: usize,
    pub id: &'a str,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueReference {
    /// Half-open UTF-8 byte offsets of the entire original spelling.
    pub start: usize,
    pub end: usize,
    /// Keep the existing canonical JSON shape; its spelling is always `#id`.
    #[serde(skip_serializing_if = "is_local")]
    pub text: String,
    /// Canonical destination, or the original key if unresolved.
    pub id: String,
    pub resolved: bool,
    /// Explanation for a historical reference that cannot be followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_local(word: &str) -> bool {
    word.starts_with('#')
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split_inclusive(char::is_whitespace).map(move |token| {
        let trimmed = token.trim_end();
        let word = trimmed.trim_start_matches(['(', '[', '{', '"', '\'', '“', '‘']);
        let start = offset + trimmed.len() - word.len();
        offset += token.len();
        let word = word.trim_end_matches([
            ')', ']', '}', '"', '\'', '”', '’', '.', ',', ';', ':', '!', '?',
        ]);
        (start, word)
    })
}

fn canonical_id(word: &str) -> Option<&str> {
    word.strip_prefix('#')
        .filter(|id| is_canonical_issue_id(id))
}

fn historical_id(word: &str) -> Option<(&str, &str)> {
    let (path, key) = word.split_once(':')?;
    // Standalone paths only. Do not pick out fragments of a URL, Markdown
    // destination or clock time. The old key is opaque, including any hyphens.
    if path.is_empty()
        || path.starts_with("//")
        || path.bytes().all(|b| b.is_ascii_digit())
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || "/.~_+-".contains(c))
        || key.is_empty()
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    Some((path, key))
}

pub(crate) fn historical_references(text: &str) -> impl Iterator<Item = (&str, &str)> {
    words(text).filter_map(|(_, word)| historical_id(word))
}

impl Ctx<'_> {
    /// Recognize standalone `#ID` tokens, optionally wrapped in prose
    /// punctuation. A URL, path, Markdown destination or bare ID is not a
    /// mention. Only exact canonical IDs in this database can resolve.
    ///
    /// # Errors
    /// Fails if the database cannot check a mentioned ID. Unknown IDs remain unresolved.
    pub fn issue_mentions<'a>(&self, text: &'a str) -> Result<Vec<IssueMention<'a>>> {
        let mut mentions = Vec::new();
        for (start, word) in words(text) {
            if let Some(id) = canonical_id(word) {
                mentions.push(IssueMention {
                    start,
                    end: start + word.len(),
                    id,
                    resolved: self.issue_exists(id)?,
                });
            }
        }
        Ok(mentions)
    }

    /// Find canonical mentions and historical `path:ID` references in source
    /// order. `origin` is the canonical ID of the issue containing `text`.
    ///
    /// # Errors
    /// Propagates lookup failures other than missing or ambiguous references,
    /// which are reported on the individual reference.
    pub fn issue_references(&self, origin: &str, text: &str) -> Result<Vec<IssueReference>> {
        let mut references = Vec::new();
        for (start, word) in words(text) {
            let (id, resolved, error) = if let Some(id) = canonical_id(word) {
                (id.to_owned(), self.issue_exists(id)?, None)
            } else if let Some((path, key)) = historical_id(word) {
                match self.lookup_imported_reference(origin, path, key) {
                    Ok(issue) => (issue.id, true, None),
                    Err(Error::Coded(e))
                        if matches!(e.code, Code::NotFound | Code::AmbiguousReference) =>
                    {
                        (key.to_owned(), false, Some(e.message))
                    }
                    Err(e) => return Err(e),
                }
            } else {
                continue;
            };
            references.push(IssueReference {
                start,
                end: start + word.len(),
                text: word.to_owned(),
                id,
                resolved,
                error,
            });
        }
        Ok(references)
    }
}
