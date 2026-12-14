use std::ffi::OsStr;

use clap_complete::CompletionCandidate;

pub(crate) fn issue_ids(current: &OsStr) -> Vec<CompletionCandidate> {
    let Some(prefix) = current.to_str() else {
        return Vec::new();
    };
    if prefix.contains(':') || std::env::var_os("TRK_DIR").is_some() {
        return Vec::new();
    }
    crate::env::read_installation()
        .and_then(|store| store.read(None, |c| c.complete_issue_ids(prefix)))
        .unwrap_or_default()
        .into_iter()
        .filter(|id| !id.contains(':'))
        .map(CompletionCandidate::new)
        .collect()
}
