//! Worker identity is independent of the issue's own repository. Installation
//! workers keep their manifest name; `:` cannot occur in a manifest name.

use crate::error::{Result, bad_args};

#[must_use]
pub fn key(repository: Option<&str>, name: &str) -> String {
    match repository {
        Some(id) => format!("repo:{id}:{name}"),
        None => name.to_owned(),
    }
}

/// Never interpret a damaged scoped identity as an installation worker.
///
/// # Errors
/// Rejects missing or invalid repository UUIDs and blank or colon-containing worker names.
pub fn split(key: &str) -> Result<(Option<&str>, &str)> {
    let invalid = || bad_args(format!("invalid worker identity '{key}'"));
    let (repository, name) = match key.strip_prefix("repo:") {
        Some(rest) => {
            let (id, name) = rest.split_once(':').ok_or_else(invalid)?;
            uuid::Uuid::parse_str(id).map_err(|_| invalid())?;
            (Some(id), name)
        }
        None => (None, key),
    };
    if name.contains(':') || name.trim().is_empty() {
        return Err(invalid());
    }
    Ok((repository, name))
}
