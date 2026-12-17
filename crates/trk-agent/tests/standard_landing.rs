//! Consumer-visible branch gate scenarios, with isolated Git/provider fixtures.
#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;

#[allow(
    clippy::unwrap_used,
    reason = "the landing scenarios require a running Python interpreter"
)]
fn scenarios(script: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("python3")
        .args(["-B", "-m", "unittest", script, "-v"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn verified_local_landing_and_interrupted_publication_recovery() {
    scenarios("scripts/test_local_merged.py");
}

#[test]
fn readonly_pr_observation_identity_ci_unknowns_and_policy() {
    scenarios("scripts/test_pr_merged.py");
}
