"""Read-only PR gate cases; fake gh only, temporary state stays in this checkout."""

import copy
import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
EXECUTABLE = ROOT / "bundles/standard/bin/pr-merged"
LOADER = importlib.machinery.SourceFileLoader("pr_merged", str(EXECUTABLE))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
gate = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(gate)
ACCEPTED, ADVANCED, MERGE, OTHER = (character * 40 for character in "abcd")

FAKE_GH = """#!{python}
import json, os, pathlib, sys
root = pathlib.Path(os.environ['FAKE_GH_DIR'])
plan = json.loads((root / 'plan.json').read_text())
index_file = root / 'index'
index = int(index_file.read_text()) if index_file.exists() else 0
assert sys.argv[1:] == ['api', 'graphql', '--hostname', os.environ['FAKE_GH_HOST'], '--input', '-'], sys.argv
request = json.load(sys.stdin)
assert set(request) == {{'query', 'variables'}}
assert request['query'].lstrip().startswith('query ')
assert 'mutation' not in request['query'].lower()
assert index < len(plan), 'unexpected provider lookup'
event = plan[index]
assert request == event['request'], (request, event['request'])
index_file.write_text(str(index + 1))
with (root / 'calls.jsonl').open('a') as log:
    log.write(json.dumps(request) + '\\n')
if 'stderr' in event:
    sys.stderr.write(event['stderr'])
    sys.exit(event.get('code', 1))
if 'raw' in event:
    sys.stdout.write(event['raw'])
else:
    json.dump(event['response'], sys.stdout)
"""


def request():
    return {"protocol": "gate-v1", "inputs": {"pr": 42},
            "context": {"repository": "/canonical/common.git", "base": "main", "head": "issue-42",
                        "head_oid": ACCEPTED,
                        "provider": {"host": "github.com", "repository": "owner/repo", "head_repository": "owner/repo"},
                        "policy": dict(gate.DEFAULT_POLICY)},
            "execution": {"wait_id": "wait-42", "revision": 7, "attempt_id": "attempt-1",
                          "definition_fingerprint": "sha256:fixture", "started_at": "2026-12-05T20:05:00Z", "timeout_ms": 30000}}


def connection(nodes=(), more=False, cursor=None):
    return {"nodes": list(nodes), "pageInfo": {"hasNextPage": more, "endCursor": cursor}}


def pull_request(**changes):
    value = {"number": 42, "state": "OPEN", "merged": False, "mergedAt": None,
             "mergeable": "MERGEABLE", "baseRefName": "main", "headRefName": "issue-42",
             "headRefOid": ACCEPTED, "repository": {"nameWithOwner": "owner/repo"},
             "headRepository": {"nameWithOwner": "owner/repo"}, "mergeCommit": None,
             "reviewThreads": connection()}
    value.update(changes)
    return value


def event(query, response=None, **variables):
    result = {"request": {"query": query, "variables": variables}}
    if response is not None:
        result["response"] = {"data": {"repository": {"nameWithOwner": variables["owner"] + "/" + variables["name"], **response}}}
    return result


def pr_event(pr):
    return event(gate.PR_QUERY, {"pullRequest": pr}, owner="owner", name="repo", number=42)


def checks_event(oid=ACCEPTED, state="SUCCESS", owner="owner", name="repo", contexts=None):
    rollup = None if state is None else {"state": state, "contexts": connection() if contexts is None else contexts}
    return event(gate.COMMIT_QUERY, {"object": {"oid": oid, "statusCheckRollup": rollup}}, owner=owner, name=name, oid=oid)


def history_event(nodes, cursor=None, more=False, next_cursor=None, oid=ADVANCED, owner="owner", name="repo"):
    return event(gate.HISTORY_QUERY, {"object": {"oid": oid, "history": connection([{"oid": value} for value in nodes], more, next_cursor)}}, owner=owner, name=name, oid=oid, cursor=cursor)


class PrMergedTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix=".pr-merged-test-", dir=ROOT)
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        fake = self.directory / "gh"
        fake.write_text(FAKE_GH.format(python=sys.executable))
        fake.chmod(0o755)
        self.environment = {**os.environ, "PATH": str(self.directory) + os.pathsep + os.environ.get("PATH", ""), "FAKE_GH_DIR": str(self.directory), "FAKE_GH_HOST": "github.com"}

    def invoke(self, value, observe=False):
        completed = subprocess.run([str(EXECUTABLE)] + (["--observe"] if observe else []),
                                   input=json.dumps(value), capture_output=True, text=True,
                                   cwd=self.directory, env=self.environment, timeout=5, check=True)
        self.assertEqual(completed.stderr, "")
        return json.loads(completed.stdout)

    def broker(self, events, value=None):
        (self.directory / "plan.json").write_text(json.dumps(events))
        (self.directory / "index").unlink(missing_ok=True)
        (self.directory / "calls.jsonl").unlink(missing_ok=True)
        result = self.invoke(value or request(), observe=True)
        count = int((self.directory / "index").read_text()) if (self.directory / "index").exists() else 0
        self.assertEqual(count, len(events), result)
        return result

    def handle(self, observation, value=None):
        value = copy.deepcopy(value or request())
        capability = copy.deepcopy(observation)
        if "error" not in capability:
            capability["reference"] = "opaque-provider-read-attempt-1"
        value["execution"]["capabilities"] = {"provider:read": capability}
        before = (self.directory / "calls.jsonl").read_bytes() if (self.directory / "calls.jsonl").exists() else None
        result = self.invoke(value)
        after = (self.directory / "calls.jsonl").read_bytes() if (self.directory / "calls.jsonl").exists() else None
        self.assertEqual(before, after, "presentation handler must not invoke gh")
        self.assertEqual(set(result["facts"]), set(gate.FIELDS))
        return result

    def observe_pr(self, pr=None, ci="SUCCESS", value=None):
        pr = pr or pull_request()
        return self.broker([pr_event(pr), checks_event(pr["headRefOid"], ci)], value)

    def assert_attention(self, broker, value=None):
        result = self.handle(broker, value)
        self.assertEqual(result["outcome"], "needs_attention", result)
        self.assertNotIn("receipt", result)
        return result

    def test_open_approved_or_pending_is_not_completion(self):
        for ci in ("SUCCESS", "PENDING", "EXPECTED", None):
            with self.subTest(ci=ci):
                pr = pull_request(reviewDecision="APPROVED")
                broker = self.observe_pr(pr, ci=ci)
                self.assertEqual(broker["evidence"], {})
                result = self.handle(broker)
                self.assertEqual(result["outcome"], "pending")
                self.assertNotIn("receipt", result)
                self.assertEqual(result["primary_link"], {"label": "owner/repo#42", "url": "https://github.com/owner/repo/pull/42"})
                self.assertEqual(result["facts"]["head_oid"], {"type": "string", "value": ACCEPTED})

    def test_trusted_host_controls_queries_and_links_despite_gh_host(self):
        self.environment["GH_HOST"] = "attacker.example"
        for host in ("github.com", "github.corp.example", "tenant.ghe.com", "git-1.example"):
            with self.subTest(host=host):
                self.environment["FAKE_GH_HOST"] = host
                value = request()
                value["context"]["provider"]["host"] = host
                pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE})
                result = self.handle(self.observe_pr(pr, value=value), value)
                self.assertEqual(result["outcome"], "satisfied")
                self.assertEqual(result["primary_link"]["url"], "https://" + host + "/owner/repo/pull/42")

    def test_invalid_trusted_hosts_fail_before_provider_lookup(self):
        hosts = (None, 42, "", "GitHub.com", "https://github.com", "github.com/path",
                 "github.com:443", "user@github.com", "github.com.", ".github.com",
                 "github..com", "-github.com", "github-.com", "git_hub.com",
                 "gíthub.com", "github.com\n", " github.com", "github.com?query",
                 "github.com#fragment", "[::1]", "a" * 64 + ".com",
                 ".".join(["a" * 63] * 4))
        for host in hosts:
            with self.subTest(host=host):
                value = request()
                value["context"]["provider"]["host"] = host
                broker = self.broker([], value)
                self.assertIn("hostname", broker["error"])
                result = self.assert_attention(broker, value)
                self.assertNotIn("primary_link", result)

    def test_host_is_not_an_accepted_input(self):
        value = request()
        value["inputs"]["host"] = "tenant.ghe.com"
        self.assert_attention(self.broker([], value), value)

    def test_merged_deleted_head_ref_retains_authenticated_identity(self):
        pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE}, headRef=None)
        result = self.handle(self.observe_pr(pr))
        self.assertEqual(result["outcome"], "satisfied")
        self.assertEqual(result["receipt"], {"bindings": gate.bindings(request()),
            "evidence": {"head_oid": {"type": "string", "value": ACCEPTED}, "merge_oid": {"type": "string", "value": MERGE},
                         "merged_at": {"type": "instant", "value": "2026-12-05T21:00:00Z"}},
            "attestations": ["opaque-provider-read-attempt-1"]})

    def test_closed_conflict_and_current_head_failures_need_attention(self):
        for changes, ci in [({"state": "CLOSED"}, "SUCCESS"), ({"mergeable": "CONFLICTING"}, "SUCCESS"), ({}, "FAILURE"), ({}, "ERROR")]:
            with self.subTest(changes=changes, ci=ci):
                self.assert_attention(self.observe_pr(pull_request(**changes), ci))

    def test_terminal_current_head_checkrun_failures_override_success_rollup(self):
        for conclusion in ("CANCELLED", "ACTION_REQUIRED", "TIMED_OUT", "STARTUP_FAILURE", "STALE", "FAILURE"):
            with self.subTest(conclusion=conclusion):
                contexts = connection([{"__typename": "CheckRun", "status": "COMPLETED", "conclusion": conclusion}])
                broker = self.broker([pr_event(pull_request()), checks_event(contexts=contexts)])
                result = self.assert_attention(broker)
                self.assertEqual(result["facts"]["head_ci"]["value"], "failure")

    def test_current_head_status_context_failure_and_pending_checkrun(self):
        cases = [({"__typename": "StatusContext", "state": "ERROR"}, "failure"),
                 ({"__typename": "StatusContext", "state": "FAILURE"}, "failure"),
                 ({"__typename": "StatusContext", "state": "PENDING"}, "pending"),
                 ({"__typename": "CheckRun", "status": "IN_PROGRESS", "conclusion": None}, "pending"),
                 ({"__typename": "CheckRun", "status": "QUEUED", "conclusion": None}, "pending"),
                 ({"__typename": "CheckRun", "status": "COMPLETED", "conclusion": "NEUTRAL"}, "success"),
                 ({"__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SKIPPED"}, "success")]
        for node, expected in cases:
            with self.subTest(node=node):
                broker = self.broker([pr_event(pull_request()), checks_event(contexts=connection([node]))])
                result = self.handle(broker)
                self.assertEqual(result["facts"]["head_ci"]["value"], expected)
                self.assertEqual(result["outcome"], "needs_attention" if expected == "failure" else "pending")

    def test_incomplete_contexts_are_unknown_unless_a_failure_is_observed(self):
        cases = [(connection([{"__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SUCCESS"}], True, "more"), None),
                 (connection([{"__typename": "CheckRun", "status": "COMPLETED", "conclusion": "CANCELLED"}], True, "more"), "failure"),
                 (connection([{"__typename": "StatusContext", "state": "ERROR"}], True, "more"), "failure"),
                 ({"nodes": [], "pageInfo": None}, None),
                 ({"nodes": None, "pageInfo": {"hasNextPage": False}}, None),
                 (connection([{"__typename": "CheckRun", "status": "COMPLETED", "conclusion": None}]), None)]
        for contexts, expected in cases:
            with self.subTest(contexts=contexts):
                broker = self.broker([pr_event(pull_request()), checks_event(contexts=contexts)])
                result = self.handle(broker)
                self.assertEqual(result["facts"]["head_ci"]["value"], expected)
                self.assertEqual(result["outcome"], "needs_attention" if expected == "failure" else "pending")
        missing = checks_event()
        missing["response"]["data"]["repository"]["object"]["statusCheckRollup"].pop("contexts")
        result = self.handle(self.broker([pr_event(pull_request()), missing]))
        self.assertIsNone(result["facts"]["head_ci"]["value"])

    def test_unknown_values_remain_null_and_zero_remains_zero(self):
        for thread_data, expected in [(None, None), ({}, None), (connection([{"isResolved": None}]), None), (connection(), 0)]:
            with self.subTest(threads=thread_data):
                result = self.handle(self.observe_pr(pull_request(mergeable="UNKNOWN", reviewThreads=thread_data), ci=None))
                self.assertEqual(result["outcome"], "pending")
                self.assertIsNone(result["facts"]["mergeability"]["value"])
                self.assertIsNone(result["facts"]["head_ci"]["value"])
                self.assertEqual(result["facts"]["unresolved_threads"]["value"], expected)

    def test_all_thread_pages_counted_not_just_first_page(self):
        pr = pull_request(reviewThreads=connection([{"isResolved": False}, {"isResolved": True}], True, "page-2"))
        page = event(gate.THREAD_QUERY, {"pullRequest": {"number": 42, "headRefOid": ACCEPTED,
                     "reviewThreads": connection([{"isResolved": False}, {"isResolved": False}])}}, owner="owner", name="repo", number=42, cursor="page-2")
        broker = self.broker([pr_event(pr), checks_event(), page])
        result = self.handle(broker)
        self.assertEqual(result["outcome"], "pending")
        self.assertEqual(result["facts"]["unresolved_threads"]["value"], 3)

    def test_incomplete_cyclic_or_changed_head_thread_pages_are_unknown(self):
        for second in [connection([{"isResolved": False}], True, "page-2"), None, connection([], True, None), connection([{}])]:
            with self.subTest(second=second):
                pr = pull_request(reviewThreads=connection([{"isResolved": False}], True, "page-2"))
                page = event(gate.THREAD_QUERY, {"pullRequest": {"number": 42, "headRefOid": ACCEPTED, "reviewThreads": second}}, owner="owner", name="repo", number=42, cursor="page-2")
                result = self.handle(self.broker([pr_event(pr), checks_event(), page]))
                self.assertIsNone(result["facts"]["unresolved_threads"]["value"])
        pr = pull_request(reviewThreads=connection([{"isResolved": False}], True, "next"))
        changed = event(gate.THREAD_QUERY, {"pullRequest": {"number": 42, "headRefOid": ADVANCED, "reviewThreads": connection()}}, owner="owner", name="repo", number=42, cursor="next")
        result = self.handle(self.broker([pr_event(pr), checks_event(), changed]))
        self.assertIsNone(result["facts"]["unresolved_threads"]["value"])

    def test_old_head_failure_does_not_poison_authenticated_advanced_head(self):
        pr = pull_request(headRefOid=ADVANCED, commits={"nodes": [{"commit": {"oid": ACCEPTED, "statusCheckRollup": {"state": "FAILURE", "contexts": connection([{"__typename": "CheckRun", "status": "COMPLETED", "conclusion": "CANCELLED"}])}}}]})
        broker = self.broker([pr_event(pr), history_event([ADVANCED], more=True, next_cursor="ancestor-page"),
                              history_event([ACCEPTED], cursor="ancestor-page"), checks_event(ADVANCED)])
        result = self.handle(broker)
        self.assertEqual(result["outcome"], "pending")
        self.assertEqual(result["facts"]["head_ci"]["value"], "success")
        self.assertEqual(result["facts"]["head_oid"]["value"], ADVANCED)

    def test_advanced_merged_head_needs_provider_ancestry(self):
        pr = pull_request(headRefOid=ADVANCED, state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE})
        broker = self.broker([pr_event(pr), history_event([ADVANCED, ACCEPTED]), checks_event(ADVANCED)])
        self.assertEqual(self.handle(broker)["receipt"]["evidence"]["head_oid"]["value"], ADVANCED)
        for history in [history_event([ADVANCED, OTHER]), history_event([ADVANCED], more=True), history_event([ADVANCED], more=True, next_cursor="loop")]:
            with self.subTest(history=history):
                events = [pr_event(pr), history]
                if history["response"]["data"]["repository"]["object"]["history"]["pageInfo"]["endCursor"] == "loop":
                    events.append(history_event([ADVANCED], cursor="loop", more=True, next_cursor="loop"))
                self.assert_attention(self.broker(events))

    def test_wrong_destination_head_and_unretained_identity_never_satisfy(self):
        merged = {"state": "MERGED", "merged": True, "mergedAt": "2026-12-05T21:00:00Z", "mergeCommit": {"oid": MERGE}}
        changes = [{"baseRefName": "other"}, {"repository": {"nameWithOwner": "other/repo"}},
                   {"headRefName": "replacement"}, {"headRepository": {"nameWithOwner": "attacker/repo"}},
                   {"headRepository": None}, {"headRefName": None}, {"headRefOid": None},
                   {"repository": {"nameWithOwner": 1}}]
        for change in changes:
            with self.subTest(change=change):
                broker = self.broker([pr_event(pull_request(**{**merged, **change}))])
                self.assertIn("error", broker)
                self.assert_attention(broker)

    def test_missing_or_malformed_merge_evidence_never_satisfies(self):
        for change in [{"mergeCommit": None}, {"mergeCommit": {"oid": "bad"}}, {"mergedAt": None}, {"mergedAt": "2026-99-01T00:00:00Z"}, {"mergedAt": "2026-12-05T20:00:00"}]:
            with self.subTest(change=change):
                pr = pull_request(**{**{"state": "MERGED", "merged": True, "mergedAt": "2026-12-05T21:00:00Z", "mergeCommit": {"oid": MERGE}}, **change})
                self.assert_attention(self.observe_pr(pr))

    def test_fork_queries_checks_and_ancestry_in_bound_head_repository(self):
        for host in ("github.com", "github.corp.example", "tenant.ghe.com"):
            with self.subTest(host=host):
                self.environment["FAKE_GH_HOST"] = host
                value = request()
                value["context"]["provider"].update(host=host, head_repository="contributor/fork")
                pr = pull_request(headRefOid=ADVANCED, headRepository={"nameWithOwner": "contributor/fork"})
                broker = self.broker([pr_event(pr), history_event([ADVANCED, ACCEPTED], owner="contributor", name="fork"),
                                      checks_event(ADVANCED, owner="contributor", name="fork")], value)
                self.assertEqual(self.handle(broker, value)["outcome"], "pending")
                for change in ({"baseRefName": "other"}, {"headRefName": "other"},
                               {"repository": {"nameWithOwner": "other/repo"}},
                               {"headRepository": {"nameWithOwner": "other/fork"}},
                               {"headRepository": None}):
                    invalid = pull_request(**{**pr, **change})
                    self.assert_attention(self.broker([pr_event(invalid)], value), value)
                self.assert_attention(self.broker([pr_event(pr), history_event([ADVANCED, OTHER], owner="contributor", name="fork")], value), value)

    def test_check_oid_mismatch_or_malformed_provider_data_fails_immediately(self):
        wrong = checks_event()
        wrong["response"]["data"]["repository"]["object"]["oid"] = OTHER
        self.assert_attention(self.broker([pr_event(pull_request()), wrong]))
        for response in [{"data": {"repository": None}}, {"errors": [{"message": "denied"}], "data": {}}, {"data": []}]:
            event_value = pr_event(pull_request())
            event_value["response"] = response
            self.assert_attention(self.broker([event_value]))
        for raw in ['{"data":', '{"data":{},"data":{}}']:
            event_value = pr_event(pull_request())
            event_value.pop("response")
            event_value["raw"] = raw
            self.assert_attention(self.broker([event_value]))

    def test_policy_changes_blocking_without_satisfying_open_pr(self):
        broker = self.observe_pr(pull_request(reviewThreads=connection([{"isResolved": False}])))
        for policy, outcome in [("pending", "pending"), ("needs_attention", "needs_attention"), ("informational", "pending")]:
            value = request()
            value["context"]["policy"]["unresolved_threads"] = policy
            self.assertEqual(self.handle(broker, value)["outcome"], outcome)
        for key, pr, ci in [("conflict", pull_request(mergeable="CONFLICTING"), "SUCCESS"), ("failed_head_ci", pull_request(), "FAILURE")]:
            broker = self.observe_pr(pr, ci)
            value = request()
            value["context"]["policy"][key] = "pending"
            result = self.handle(broker, value)
            self.assertEqual(result["outcome"], "pending")
            self.assertNotIn("receipt", result)
        value = request()
        value["context"]["policy"] = {key: "informational" for key in gate.DEFAULT_POLICY}
        self.assert_attention(self.broker([pr_event(pull_request(baseRefName="wrong"))], value), value)

    def test_error_or_missing_capability_and_receipt_mismatch_never_complete(self):
        self.assert_attention({"error": "Authentication failed"})
        self.assertEqual(self.invoke(request())["outcome"], "needs_attention")
        pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE})
        original = self.observe_pr(pr)
        for change in ["bindings", "evidence", "oid"]:
            broker = copy.deepcopy(original)
            if change == "bindings":
                broker["bindings"]["revision"] += 1
            elif change == "evidence":
                broker["evidence"] = {}
            else:
                broker["evidence"]["head_oid"] = OTHER
            self.assert_attention(broker)

    def test_literal_inputs_cannot_select_paths_urls_queries_or_commands(self):
        for inputs in [{"pr": True}, {"pr": 0}, {"pr": -1}, {"pr": "42"}, {"pr": "$(touch marker)"}, {"pr": "https://github.com/owner/repo/pull/42"}, {"pr": 42, "repository": "other/repo"}, {"pr": 42, "query": "mutation"}, {"pr": 42, "script": "./bad"}]:
            with self.subTest(inputs=inputs):
                value = request()
                value["inputs"] = inputs
                self.assert_attention(self.broker([], value), value)
        self.assertFalse((self.directory / "marker").exists())

    def test_auth_permission_notfound_and_nontransport_errors_do_not_retry(self):
        for diagnostic in ["HTTP 401: Authentication required", "HTTP 403: permission denied", "HTTP 404: not found", "GraphQL: forbidden", "malformed response", "HTTP 403: TLS permission denied"]:
            with self.subTest(diagnostic=diagnostic):
                failure = pr_event(pull_request())
                failure.pop("response")
                failure["stderr"] = diagnostic
                self.assert_attention(self.broker([failure]))

    def test_diagnostics_bounded_and_only_declared_facts_returned(self):
        broker = {"error": "\x1b]8;;https://evil.invalid\x07" + "x" * 10000,
                  "facts": {"state": "open", "head_ci": None, "unresolved_threads": None, "extra": "ignored"}}
        result = self.assert_attention(broker)
        self.assertLessEqual(len(result["summary"].encode()), 700)
        self.assertNotIn("\x1b", result["summary"])
        self.assertNotIn("\x07", result["summary"])
        self.assertIsNone(result["facts"]["unresolved_threads"]["value"])


class RetryBudgetTests(unittest.TestCase):
    def query_with(self, outcomes, timeout=30000, elapsed=None):
        clock = [0.0]
        sleeps = []
        def sleep(seconds):
            sleeps.append(seconds)
            clock[0] += seconds
        def run(*args, **kwargs):
            self.assertEqual(args[0], ["gh", "api", "graphql", "--hostname", "github.com", "--input", "-"])
            self.assertGreater(kwargs["timeout"], 0)
            if elapsed:
                clock[0] += elapsed
            value = outcomes.pop(0)
            if isinstance(value, Exception):
                raise value
            return value
        with mock.patch.object(gate.time, "monotonic", side_effect=lambda: clock[0]), mock.patch.object(gate.time, "sleep", side_effect=sleep), mock.patch.object(gate.subprocess, "run", side_effect=run) as process:
            try:
                result = gate.GitHub("github.com", timeout).query(gate.PR_QUERY, owner="owner", name="repo", number=42)
                error = None
            except gate.ObservationError as caught:
                result, error = None, str(caught)
            return result, error, sleeps, process.call_count

    @staticmethod
    def failure(message):
        return subprocess.CompletedProcess([], 1, "", message)

    def test_transient_connection_tls_and_read_failures_retry_twice(self):
        success = subprocess.CompletedProcess([], 0, '{"data":{"ok":true}}', "")
        for diagnostic in ["dial tcp: refused", "TLS handshake timeout", "read: connection reset", "unexpected EOF"]:
            with self.subTest(diagnostic=diagnostic):
                result, error, sleeps, count = self.query_with([self.failure(diagnostic), self.failure(diagnostic), success])
                self.assertEqual(result, {"ok": True})
                self.assertIsNone(error)
                self.assertEqual(sleeps, [2, 2])
                self.assertEqual(count, 3)

    def test_transient_exhaustion_never_exceeds_three_lookups(self):
        _, error, sleeps, count = self.query_with([self.failure("dial tcp failed")] * 3)
        self.assertIn("Provider lookup failed", error)
        self.assertEqual(sleeps, [2, 2])
        self.assertEqual(count, 3)

    def test_retry_cannot_sleep_beyond_timeout_and_cannot_reset_budget(self):
        _, error, sleeps, count = self.query_with([self.failure("TLS timeout")], timeout=2000)
        self.assertIn("timeout", error)
        self.assertEqual((sleeps, count), ([], 1))
        _, error, sleeps, count = self.query_with([self.failure("dial tcp failed")] * 2, timeout=5000, elapsed=1)
        self.assertIn("timeout", error)
        self.assertEqual((sleeps, count), ([2], 2))

    def test_retry_and_deadline_budgets_are_shared_across_query_pages(self):
        success = subprocess.CompletedProcess([], 0, '{"data":{}}', "")
        outcomes = [self.failure("dial tcp failed"), self.failure("TLS read failed"), success,
                    self.failure("read: connection reset")]
        with mock.patch.object(gate.time, "monotonic", return_value=0), mock.patch.object(gate.time, "sleep") as sleep, mock.patch.object(gate.subprocess, "run", side_effect=outcomes) as process:
            client = gate.GitHub("github.com", 30000)
            client.query(gate.PR_QUERY)
            with self.assertRaises(gate.ObservationError):
                client.query(gate.THREAD_QUERY)
            self.assertEqual(sleep.call_args_list, [mock.call(2), mock.call(2)])
            self.assertEqual(process.call_count, 4)
        clock = [0]
        with mock.patch.object(gate.time, "monotonic", side_effect=lambda: clock[0]), mock.patch.object(gate.subprocess, "run", return_value=success) as process:
            client = gate.GitHub("github.com", 1000)
            client.query(gate.PR_QUERY)
            clock[0] = 1
            with self.assertRaises(gate.ObservationError):
                client.query(gate.THREAD_QUERY)
            self.assertEqual(process.call_count, 1)

    def test_process_timeout_missing_client_and_malformed_json_are_immediate(self):
        for outcome in [subprocess.TimeoutExpired(["gh"], 1), FileNotFoundError("no client"), subprocess.CompletedProcess([], 0, "not json", ""), self.failure("HTTP 401: Authentication failed")]:
            with self.subTest(outcome=outcome):
                _, error, sleeps, count = self.query_with([outcome])
                self.assertIsNotNone(error)
                self.assertEqual((sleeps, count), ([], 1))


if __name__ == "__main__":
    unittest.main()
