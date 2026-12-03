use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn recipes() -> [(&'static str, &'static str); 4] {
    [
        (
            "shared prompt",
            include_str!("../../../seed/prompts/_landing.pr.md.j2")
                .split_once("```sh\n")
                .unwrap()
                .1
                .split_once("```")
                .unwrap()
                .0,
        ),
        (
            "manual",
            example(include_str!("../../../docs/waiting-and-queue.md")),
        ),
        (
            "skill",
            example(include_str!("../../../skills/trk/SKILL.md")),
        ),
        (
            "packaged standard@1",
            example(include_str!(
                "../../../bundles/standard/prompts/landings/github_pr.md.j2"
            )),
        ),
    ]
}

fn example(text: &str) -> &str {
    text.split_once("pr_condition=$(cat <<'CONDITION'\n")
        .unwrap()
        .1
        .split_once("CONDITION\n")
        .unwrap()
        .0
}

fn executable(root: &Path, name: &str, contents: &str) {
    let path = root.join(name);
    std::fs::write(&path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct Run {
    output: Output,
    calls: usize,
    sleeps: Vec<String>,
}

fn run(recipe: &str, failures: usize, error: &str, response: &Value) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let tmp = root.join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    std::fs::write(root.join("response.json"), response.to_string()).unwrap();
    executable(
        root,
        "gh",
        r#"#!/bin/sh
set -eu
# Only lookups are permitted: in particular, never merge a PR.
[ "$#" -eq 7 ] && [ "$1 $2 $3 $4 $6" = 'pr view 12 --json --jq' ] || exit 9
calls=0
[ ! -f "$STUB_ROOT/calls" ] || calls=$(cat "$STUB_ROOT/calls")
calls=$((calls + 1))
printf '%s\n' "$calls" > "$STUB_ROOT/calls"
# Fail non-transiently if a regression retries forever, rather than hanging CI.
[ "$calls" -le 4 ] || { echo 'too many lookups' >&2; exit 1; }
if [ "$calls" -le "$FAILURES" ]; then
  printf '%s\n' 'partial response'
  printf '%s\nattempt %s\n' "$LOOKUP_ERROR" "$calls" >&2
  exit 75
fi
# Exercise the real jq filter, not a fabricated classification result.
exec jq -r "$7" "$STUB_ROOT/response.json"
"#,
    );
    executable(
        root,
        "sleep",
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$STUB_ROOT/sleeps\"\n",
    );
    let output = Command::new("sh")
        .args(["-c", recipe])
        .env(
            "PATH",
            format!("{}:{}", root.display(), std::env::var("PATH").unwrap()),
        )
        .env("TMPDIR", &tmp)
        .env("STUB_ROOT", root)
        .env("FAILURES", failures.to_string())
        .env("LOOKUP_ERROR", error)
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(root.join("calls"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let sleeps = std::fs::read_to_string(root.join("sleeps"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        std::fs::read_dir(tmp).unwrap().count(),
        0,
        "temporary stderr file leaked"
    );
    Run {
        output,
        calls,
        sleeps,
    }
}

fn open_pr() -> Value {
    json!({
        "state": "OPEN", "baseRefName": "develop", "mergeable": "MERGEABLE",
        "headRefOid": "abc123", "statusCheckRollup": []
    })
}

#[test]
fn transport_failures_recover_within_budget_and_fail_after_it() {
    for (name, recipe) in recipes() {
        for error in [
            "error connecting to github.example.invalid\ncheck your internet connection",
            "Post https://github.example.invalid/graphql: dial tcp 192.0.2.1:443: i/o timeout",
            "Post https://github.example.invalid/graphql: net/http: TLS handshake timeout",
            "Post https://github.example.invalid/graphql: read tcp 192.0.2.2:1234->192.0.2.1:443: i/o timeout",
            "dial tcp 192.0.2.1:443: connect: connection refused",
            "read tcp 192.0.2.2:1234->192.0.2.1:443: read: connection reset by peer",
        ] {
            for failures in [1, 2, 3, 10] {
                let run = run(recipe, failures, error, &open_pr());
                let context = format!("{name}: {error}: {failures}: {:?}", run.output);
                assert_eq!(run.calls, (failures + 1).min(3), "{context}");
                assert_eq!(run.sleeps, vec!["2"; failures.min(2)], "{context}");
                assert!(run.output.stdout.is_empty(), "{context}");
                if failures < 3 {
                    assert_eq!(run.output.status.code(), Some(75), "{context}");
                    assert!(run.output.stderr.is_empty(), "{context}");
                } else {
                    assert_eq!(run.output.status.code(), Some(1), "{context}");
                    assert_eq!(
                        String::from_utf8_lossy(&run.output.stderr),
                        format!("could not read PR status\n{error}\nattempt 3\n"),
                        "{context}"
                    );
                }
            }
        }
    }
}

#[test]
fn authentication_permission_and_other_query_errors_fail_immediately() {
    for (name, recipe) in recipes() {
        for error in [
            "HTTP 401: Bad credentials",
            "GraphQL: Resource not accessible by integration (repository.pullRequest)",
            "HTTP 403: Must have admin rights to Repository",
            "no pull requests found for branch example",
        ] {
            let run = run(recipe, 10, error, &open_pr());
            assert_eq!(run.calls, 1, "{name}: {error}");
            assert!(run.sleeps.is_empty(), "{name}: {error}");
            assert!(run.output.stdout.is_empty(), "{name}: {error}");
            assert_eq!(run.output.status.code(), Some(1), "{name}: {error}");
            assert_eq!(
                String::from_utf8_lossy(&run.output.stderr),
                format!("could not read PR status\n{error}\nattempt 1\n"),
                "{name}"
            );
        }
    }
}

#[test]
fn pr_states_keep_waiting_actionable_failures_and_merge_success_distinct() {
    let mut cases = vec![(open_pr(), 75, String::new())];
    let mut unknown = open_pr();
    unknown["mergeable"] = json!("UNKNOWN");
    unknown["statusCheckRollup"] = Value::Null;
    cases.push((unknown.clone(), 75, String::new()));
    unknown["statusCheckRollup"] = json!([
        {"__typename": "CheckRun", "name": "build", "status": "IN_PROGRESS", "conclusion": null},
        {"__typename": "StatusContext", "context": "deploy", "state": "PENDING"}
    ]);
    cases.push((unknown.clone(), 75, String::new()));
    for conclusion in [
        "FAILURE",
        "TIMED_OUT",
        "CANCELLED",
        "ACTION_REQUIRED",
        "STARTUP_FAILURE",
        "STALE",
    ] {
        let mut failed = unknown.clone();
        failed["statusCheckRollup"][0] = json!({
            "__typename": "CheckRun", "name": "build", "status": "COMPLETED",
            "conclusion": conclusion, "detailsUrl": "https://example.invalid/build"
        });
        cases.push((
            failed,
            1,
            format!(
                "CI failed on head abc123:\nbuild: {conclusion} https://example.invalid/build\n"
            ),
        ));
    }
    for state in ["FAILURE", "ERROR"] {
        let mut failed = unknown.clone();
        failed["statusCheckRollup"][1] = json!({
            "__typename": "StatusContext", "context": "deploy", "state": state,
            "targetUrl": "https://example.invalid/deploy"
        });
        cases.push((
            failed,
            1,
            format!("CI failed on head abc123:\ndeploy: {state} https://example.invalid/deploy\n"),
        ));
    }
    let mut conflicting = unknown.clone();
    conflicting["mergeable"] = json!("CONFLICTING");
    cases.push((
        conflicting,
        1,
        "PR conflicts with base branch develop\n".into(),
    ));
    let mut closed = unknown.clone();
    closed["state"] = json!("CLOSED");
    cases.push((closed, 1, "PR closed without merging\n".into()));
    let mut merged = unknown;
    merged["state"] = json!("MERGED");
    cases.push((merged, 0, String::new()));
    for (name, recipe) in recipes() {
        for (response, code, stdout) in &cases {
            // Verify the state is still honored after recovering on the last attempt.
            for failures in [0, 2] {
                let run = run(
                    recipe,
                    failures,
                    "net/http: TLS handshake timeout",
                    response,
                );
                let context = format!("{name}: {response}: {:?}", run.output);
                assert_eq!(run.output.status.code(), Some(*code), "{context}");
                assert_eq!(
                    String::from_utf8_lossy(&run.output.stdout),
                    *stdout,
                    "{context}"
                );
                assert!(run.output.stderr.is_empty(), "{context}");
                assert_eq!(run.calls, failures + 1, "{context}");
            }
        }
    }
}
