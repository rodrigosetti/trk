//! Read-only identity lookup shared by adoption and PR wait admission. This
//! observation is not a completion receipt and grants no provider authority.
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use trk_core::adoption::PullRequest;
use trk_core::{Error, Result};

use super::{ObservedPr, admission_error};

const QUERY: &str = "query TrkPullRequest($owner:String!,$name:String!,$number:Int!) {
  repository(owner:$owner,name:$name) {
    nameWithOwner
    pullRequest(number:$number) {
      id number url state baseRefName headRefName headRefOid
      headRef { name }
      repository { nameWithOwner }
      headRepository { nameWithOwner }
    }
  }
}";

#[derive(Deserialize)]
struct Response {
    data: Data,
    #[serde(default)]
    errors: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Data {
    repository: Destination,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Destination {
    name_with_owner: String,
    pull_request: Option<Pr>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pr {
    id: String,
    url: String,
    number: i64,
    state: String,
    base_ref_name: String,
    head_ref_name: String,
    head_ref_oid: String,
    head_ref: Option<Head>,
    repository: Repository,
    head_repository: Option<Repository>,
}

#[derive(Deserialize)]
struct Head {
    name: String,
}

fn refusal(reason: &str, message: &str) -> Error {
    admission_error(format!("{reason}: {message}")).with_detail("reason", reason)
}

fn unavailable(message: &str) -> Error {
    refusal("PR_LOOKUP_FAILED", message).with_hint(
        "Check gh authentication, repository access and network connectivity, then retry.",
    )
}

// Do not let a hung client or excessive output tie up the local service. Keep
// diagnostics independent of gh's stderr, which may contain credentials.
fn query(host: &str, request: &[u8]) -> std::io::Result<Vec<u8>> {
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    let mut child = Command::new("gh")
        .args(["api", "graphql", "--hostname", host, "--input", "-"])
        .env_remove("GH_HOST")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::piped())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| {
        child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("missing gh stdin"))?
            .write_all(request)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut bytes = Vec::new();
        let mut response = Read::by_ref(&mut reader).take(64 * 1024);
        while Instant::now() < deadline {
            match response.read_to_end(&mut bytes) {
                Ok(_) if response.limit() == 0 => {
                    return Err(std::io::Error::other("oversized gh response"));
                }
                Ok(_) => {
                    if let Some(status) = child.try_wait()? {
                        if status.success() {
                            return Ok(bytes);
                        }
                        return Err(std::io::Error::other(format!("gh exited with {status}")));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(std::io::ErrorKind::TimedOut.into())
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub(crate) fn github_pr(provider: &Value, number: i64) -> Result<ObservedPr> {
    let (Some(host), Some(destination), Some(source)) = (
        provider["host"].as_str(),
        provider["repository"].as_str(),
        provider["head_repository"].as_str(),
    ) else {
        return Err(admission_error(
            "PR lookup requires a trusted GitHub landing",
        ));
    };
    let (owner, name) = destination
        .split_once('/')
        .ok_or_else(|| admission_error("invalid GitHub repository"))?;
    if number <= 0 || i32::try_from(number).is_err() {
        return Err(admission_error(
            "expected a positive GitHub PR number within the GraphQL integer range",
        ));
    }
    let request = serde_json::to_vec(
        &json!({"query": QUERY, "variables": {"owner":owner, "name":name, "number":number}}),
    )?;
    if request.len() > 4096 {
        return Err(admission_error(
            "GitHub repository name exceeds the PR lookup limit",
        ));
    }
    let response = query(host, &request)
        .map_err(|error| unavailable(&format!("GitHub PR lookup failed: {error}")))?;
    let response: Response = serde_json::from_slice(&response)
        .map_err(|_| unavailable("Incomplete or malformed GitHub PR response"))?;
    if !response.errors.is_empty() {
        return Err(unavailable("GitHub returned errors during PR lookup"));
    }
    let repository = response.data.repository;
    let pr = repository
        .pull_request
        .ok_or_else(|| unavailable("PR unavailable in the selected repository"))?;
    if !repository.name_with_owner.eq_ignore_ascii_case(destination)
        || !pr
            .repository
            .name_with_owner
            .eq_ignore_ascii_case(destination)
    {
        return Err(refusal(
            "PR_DESTINATION_MISMATCH",
            "PR destination differs from the trusted repository",
        ));
    }
    let url = format!("https://{host}/{destination}/pull/{number}");
    if pr.number != number
        || pr.id.trim().is_empty()
        || pr.id.chars().any(char::is_control)
        || !pr.url.eq_ignore_ascii_case(&url)
    {
        return Err(refusal(
            "PR_IDENTITY_MISMATCH",
            "GitHub returned a different PR number, host or URL, or no stable ID",
        ));
    }
    if !matches!(pr.state.as_str(), "OPEN" | "CLOSED" | "MERGED")
        || pr.base_ref_name.is_empty()
        || pr.base_ref_name.chars().any(char::is_control)
    {
        return Err(unavailable("Malformed GitHub PR state or base"));
    }
    let Some(head_repository) = pr.head_repository else {
        return Err(refusal(
            "PR_HEAD_MISSING",
            "PR source repository was deleted or is unavailable",
        ));
    };
    if !head_repository.name_with_owner.eq_ignore_ascii_case(source) {
        return Err(refusal(
            "PR_SOURCE_MISMATCH",
            "PR source repository differs from the configured push repository",
        )
        .with_detail("source_repository", head_repository.name_with_owner)
        .with_detail("expected_source_repository", source));
    }
    if pr
        .head_ref
        .as_ref()
        .is_some_and(|head| head.name != pr.head_ref_name)
    {
        return Err(refusal(
            "PR_SOURCE_MISMATCH",
            "PR source branch changed during lookup",
        ));
    }
    if pr.head_ref_name.is_empty()
        || pr.head_ref_name.chars().any(char::is_control)
        || (pr.state == "OPEN" && pr.head_ref.is_none())
        || !matches!(pr.head_ref_oid.len(), 40 | 64)
        || !pr.head_ref_oid.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(refusal(
            "PR_HEAD_MISSING",
            "PR source branch or commit was deleted, changed or is unavailable",
        ));
    }
    Ok(ObservedPr {
        pr: PullRequest {
            number,
            url,
            id: pr.id,
        },
        branch: pr.head_ref_name,
        base: pr.base_ref_name,
        head: pr.head_ref_oid,
        state: pr.state,
    })
}

pub(super) fn admit(id: &str, context: &Value, number: i64) -> Result<()> {
    let provider = &context["provider"];
    let expected = &context["work_binding"]["pr"];
    let url = format!(
        "https://{}/{}/pull/{number}",
        provider["host"].as_str().unwrap_or_default(),
        provider["repository"].as_str().unwrap_or_default()
    );
    let rejected = |error: Error| {
        let error = if error.hint().is_some() {
            error
        } else {
            error.with_hint(format!("No wait created. To preserve this PR, preview adoption: trk adopt {id} --pr {url} --dry-run --json"))
        };
        error.with_issue(id).with_detail("pr", number).with_detail("expected", json!({
            "provider": provider, "branch": context["branch"], "base": context["base"], "pr": expected,
        }))
    };
    if !expected.is_null() && expected["number"] != number {
        return Err(rejected(refusal(
            "PR_IDENTITY_MISMATCH",
            "Explicit PR number differs from the launch binding",
        )));
    }
    let observed = github_pr(provider, number).map_err(rejected)?;
    let mismatch = if !expected.is_null()
        && (expected["id"] != observed.pr.id || expected["url"] != observed.pr.url)
    {
        refusal(
            "PR_IDENTITY_MISMATCH",
            "GitHub PR identity differs from the launch binding",
        )
    } else if context["branch"] != observed.branch {
        refusal(
            "PR_SOURCE_MISMATCH",
            &format!(
                "PR #{number} source branch {:?} differs from the issue branch {}",
                observed.branch, context["branch"]
            ),
        )
    } else if context["base"] != observed.base {
        refusal(
            "PR_BASE_MISMATCH",
            &format!(
                "PR #{number} targets {:?}, not the bound base {}",
                observed.base, context["base"]
            ),
        )
    } else if observed.state == "CLOSED" {
        refusal("PR_CLOSED", "PR closed without merging; inspect its status before continuing")
            .with_hint("No wait created. Resolve the closed PR with its owner; do not create a replacement automatically.")
    } else {
        // The broker, not this lookup, enforces the accepted completion policy
        // against the local accepted OID, and proves any eventual merge.
        return Ok(());
    };
    Err(rejected(mismatch).with_detail(
        "observed",
        json!({
            "pr": observed.pr, "branch": observed.branch, "base": observed.base,
            "head": observed.head, "state": observed.state,
        }),
    ))
}
