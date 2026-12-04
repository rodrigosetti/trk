use super::*;

#[test]
fn run_note_is_rejected_without_explicit_id() {
    let env = Env::new();
    let output = env
        .cmd()
        .args(["--json", "run", "A one-time note"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["error"]["code"], "bad_args");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("explicit issue ID")
    );
}
