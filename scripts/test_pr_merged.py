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

def load_gate(path):
    loader = importlib.machinery.SourceFileLoader("pr_merged", str(path))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.object(sys, "dont_write_bytecode", True):
        loader.exec_module(module)
    return module


gate = load_gate(ROOT / "bundles/standard/bin/pr-merged")
project_gate = load_gate(ROOT / "bundles/trk/bin/pr-merged")
ACCEPTED, ADVANCED, MERGE, OTHER = (character * 40 for character in "abcd")
HEAD_BRANCH = "trk/08md2"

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


def request(completion_policy="strict_ancestry"):
    return {"protocol": "gate-v1", "inputs": {"pr": 42},
            "context": {"repository": "/canonical/common.git", "base": "main", "head": HEAD_BRANCH,
                        "repository_id": "local-checkout",
                        "head_oid": ACCEPTED, "completion_policy": completion_policy,
                        "provider": {"host": "github.com", "repository": "owner/repo", "head_repository": "owner/repo"},
                        "policy": dict(gate.DEFAULT_POLICY)},
            "execution": {"wait_id": "wait-42", "revision": 7, "attempt_id": "attempt-1",
                          "definition_fingerprint": "sha256:fixture", "started_at": "2026-12-05T20:05:00Z", "timeout_ms": 30000}}


def connection(nodes=(), more=False, cursor=None):
    return {"nodes": list(nodes), "pageInfo": {"hasNextPage": more, "endCursor": cursor}}


def pull_request(**changes):
    value = {"number": 42, "state": "OPEN", "merged": False, "mergedAt": None,
             "mergeable": "MERGEABLE", "baseRefName": "main", "headRefName": HEAD_BRANCH,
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


class PrGateFixture(unittest.TestCase):
    executable = gate.__file__
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix=".pr-merged-test-", dir=ROOT)
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        fake = self.directory / "gh"
        fake.write_text(FAKE_GH.format(python=sys.executable))
        fake.chmod(0o755)
        self.environment = {**os.environ, "PATH": str(self.directory) + os.pathsep + os.environ.get("PATH", ""), "FAKE_GH_DIR": str(self.directory), "FAKE_GH_HOST": "github.com"}

    def invoke(self, value, *args):
        completed = subprocess.run([self.executable, *args],
                                   input=json.dumps(value), capture_output=True, text=True,
                                   cwd=self.directory, env=self.environment, timeout=5, check=True)
        self.assertEqual(completed.stderr, "")
        return json.loads(completed.stdout)

    def broker(self, events, value=None, mode="--observe"):
        (self.directory / "plan.json").write_text(json.dumps(events))
        (self.directory / "index").unlink(missing_ok=True)
        (self.directory / "calls.jsonl").unlink(missing_ok=True)
        result = self.invoke(value or request(), mode)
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


class PrIdentityTests(PrGateFixture):
    modules = (gate, project_gate)
    url = "https://github.com/owner/repo/pull/42"
    fetch = "https://GitHub.com/Owner/REPO.git"
    push = "git@github.com:OWNER/Repo.git"

    def adoption(self):
        return {"protocol": "resolve-v1", "operation": "adopt", "inputs": {}, "issue": "test",
                "link_hosts": ["github.com"], "primary_worktree": str(self.directory),
                "worktree": str(self.directory), "repository_id": "local-checkout",
                "reference": "https://GITHUB.com/oWnEr/rePo/pull/42/", "base": "main", "branch": None}

    def resolution_pr(self, **changes):
        return pull_request(id="PR_42", url="https://github.com/Owner/Repo/pull/42",
                            headRef={"name": HEAD_BRANCH}, **changes)

    def test_resolve_v1_canonicalizes_origins_reference_and_admission(self):
        self.environment = {k: v for k, v in self.environment.items() if not k.startswith("GIT_")}
        self.environment.update(HOME=str(self.directory), XDG_CONFIG_HOME=str(self.directory))
        for args in (["init", "--quiet"], ["remote", "add", "origin", self.fetch],
                     ["remote", "set-url", "--push", "origin", self.push]):
            subprocess.run(["git", *args], cwd=self.directory, env=self.environment, check=True)
        for module in self.modules:
            with self.subTest(bundle=module.__file__):
                self.executable = module.__file__
                pr = self.resolution_pr(repository={"nameWithOwner": "Owner/Repo"},
                                        headRepository={"nameWithOwner": "OWNER/REPO"})
                events = [event(module.RESOLVE_QUERY, {"pullRequest": pr}, owner="owner", name="repo", number=42)]
                value = self.adoption()
                binding = self.broker(events, value, "--resolve")
                self.assertEqual(binding["protocol"], "resolve-v1")
                self.assertEqual(binding["provider"], request()["context"]["provider"])
                self.assertEqual(binding["source_repository"], "owner/repo")
                self.assertEqual(binding["destination_repository"], "owner/repo")
                self.assertEqual(binding["target"]["reference"], self.url)
                value.update(operation="admit", branch=HEAD_BRANCH, inputs={"pr": 42}, work_binding=binding)
                self.assertEqual(self.broker(events, value, "--resolve"), binding)

    def resolve(self, module, value, pr, fetch=None, push=None):
        def read(argv, cwd=None, payload=None):
            if argv[0] == "git":
                url = (push or self.push) if "--push" in argv else (fetch or self.fetch)
                return (url + "\n").encode()
            self.assertIsNotNone(pr, "untrusted reference reached provider lookup")
            return json.dumps({"data": {"repository": {"nameWithOwner": "owner/repo", "pullRequest": pr}}}).encode()
        with mock.patch.object(module, "read_client", side_effect=read):
            return module.resolve(value)

    def test_unsupported_completion_policy_refuses_before_lookup(self):
        for module in self.modules:
            for operation in ("adopt", "admit"):
                value = dict(self.adoption(), operation=operation, branch=HEAD_BRANCH,
                             inputs={"pr": 42}, completion_policy="strict_ancestry_typo")
                with self.subTest(bundle=module.__file__, operation=operation), self.assertRaises(module.Refusal) as refusal:
                    self.resolve(module, value, None)
                self.assertEqual(refusal.exception.reason, "PR_POLICY")
                self.assertIn("completion policy", str(refusal.exception))

    def test_origin_ambiguity_and_untrusted_references_fail_before_lookup(self):
        for module in self.modules:
            for role in ("fetch", "push"):
                for op in ("adopt", "admit"):
                    with self.subTest(bundle=module.__file__, role=role, op=op):
                        value = dict(self.adoption(), operation=op, branch=HEAD_BRANCH, inputs={"pr": 42})
                        urls = self.fetch + "\nhttps://secret@example.com/other/repo"
                        with self.assertRaises(module.Refusal) as refusal:
                            self.resolve(module, value, None, **{role: urls})
                        self.assertEqual(refusal.exception.reason, "PR_ORIGIN_MISMATCH")
                        self.assertIn(f"exactly one origin {role} URL", refusal.exception.hint)
                        self.assertNotIn("secret", str(refusal.exception))
            with self.assertRaises(module.Refusal) as fork:
                self.resolve(module, self.adoption(), None, push="git@github.com:fork/Repo.git")
            self.assertEqual(fork.exception.reason, "FORK_NOT_ALLOWED")
            for reference in (self.url.replace("owner", "fork"), self.url.replace("github.com", "github.com.example"),
                              self.url + "?x", self.url + "/files", self.url.replace("42", "042"),
                              self.url.replace("42", "４２"), self.url.replace("github", "gİthub")):
                with self.subTest(bundle=module.__file__, reference=reference):
                    with self.assertRaises(module.Refusal) as refusal:
                        self.resolve(module, dict(self.adoption(), reference=reference), None)
                    self.assertEqual(refusal.exception.reason, "PR_REPOSITORY_MISMATCH")

    def test_only_delivered_exact_binding_can_resolve_merged_pr(self):
        for module in self.modules:
            value = self.adoption()
            binding = self.resolve(module, value, self.resolution_pr())
            binding.update(worktree=value["worktree"], worktree_identity="stable", repository_id="local-checkout")
            merged = dict(self.resolution_pr(), state="MERGED", headRef=None, headRefOid=ADVANCED)
            delivered = dict(value, delivered=True, work_binding=binding, reference=self.url)
            result = self.resolve(module, delivered, merged)
            self.assertEqual(result["target"], dict(binding["target"], state="MERGED"))
            self.assertEqual(result["head_oid"], ADVANCED)
            for changes in ({"id": "PR_replacement"}, {"url": self.url + "1"}, {"number": 41},
                            {"headRefName": "other"}, {"baseRefName": "release"}, {"state": "CLOSED"},
                            {"state": "OPEN", "headRef": {"name": HEAD_BRANCH}},
                            {"headRepository": {"nameWithOwner": "fork/repo"}},
                            {"repository": {"nameWithOwner": "owner/elsewhere"}}):
                with self.subTest(bundle=module.__file__, observed=changes), self.assertRaises(module.Refusal):
                    self.resolve(module, delivered, dict(merged, **changes))
            for changes in ({"delivered": False}, {"delivered": 1}, {"delivered": "true"}, {"work_binding": None},
                            {"worktree": "/other"}, {"repository_id": "replacement"}, {"base": "release"},
                            {"reference": None, "branch": HEAD_BRANCH}, {"operation": "admit", "branch": HEAD_BRANCH,
                                                                       "inputs": {"pr": 42}}):
                with self.subTest(bundle=module.__file__, request=changes), self.assertRaises(module.Refusal):
                    self.resolve(module, dict(delivered, **changes), merged)
            for changes in ({"target": None}, {"target": dict(binding["target"], reference=self.url + "1")},
                            {"target": dict(binding["target"], inputs={"pr": 41})}, {"worktree_identity": ""},
                            {"branch": "another"}, {"source_repository": "fork/repo"},
                            {"destination_repository": "other/repo"}):
                with self.subTest(bundle=module.__file__, binding=changes), self.assertRaises(module.Refusal):
                    self.resolve(module, dict(delivered, work_binding=dict(binding, **changes)), merged)
            with self.assertRaises(module.Refusal) as initial:
                self.resolve(module, value, merged)
            self.assertEqual(initial.exception.reason, "PR_NOT_OPEN")

    def test_accepted_id_is_required_on_first_and_subsequent_pages(self):
        value = request("pr_level")
        value["context"]["target"] = {"id": "PR_42", "inputs": {"pr": 42}, "reference": self.url}
        for module in self.modules:
            self.executable = module.__file__
            for first, second, oid in [(None, None, ACCEPTED), ("replacement", None, ACCEPTED),
                                       ("PR_42", None, ACCEPTED), ("PR_42", "replacement", ADVANCED),
                                       ("PR_42", "PR_42", ACCEPTED)]:
                with self.subTest(bundle=module.__file__, first=first, second=second, oid=oid):
                    pr = pull_request(id=first, state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z",
                                      mergeCommit={"oid": MERGE}, reviewThreads=connection([{"isResolved": True}], True, "next"))
                    events = [event(module.PR_QUERY, {"pullRequest": pr}, owner="owner", name="repo", number=42)]
                    if first == "PR_42":
                        page = {"id": second, "number": 42, "headRefOid": oid, "reviewThreads": connection()}
                        events.extend([checks_event(), event(module.THREAD_QUERY, {"pullRequest": page},
                                                             owner="owner", name="repo", number=42, cursor="next")])
                    broker = self.broker(events, value)
                    if second == "PR_42":
                        self.assertEqual(self.handle(broker, value)["outcome"], "satisfied")
                    else:
                        self.assertIn("identity", self.assert_attention(broker, value)["summary"])


class TrkReviewTests(PrGateFixture):
    executable = project_gate.__file__
    project = project_gate
    copilot = {"id": "BOT_kgDOCnlnWA"}

    @staticmethod
    def thread(author, resolved=False):
        return {"isResolved": resolved, "comments": connection([{"author": author}])}

    def observe(self, first, second=None, page_oid=ACCEPTED, ci="SUCCESS", **changes):
        pr = pull_request(reviewThreads=connection(first, second is not None, "next"), **changes)
        events = [event(self.project.PR_QUERY, {"pullRequest": pr}, owner="owner", name="repo", number=42),
                  checks_event(pr["headRefOid"], ci)]
        if second is not None:
            page = {"number": 42, "headRefOid": page_oid, "reviewThreads": connection(second)}
            events.append(event(self.project.THREAD_QUERY, {"pullRequest": page},
                                owner="owner", name="repo", number=42, cursor="next"))
        return self.broker(events, request("pr_level"))

    def test_only_unresolved_copilot_roots_wake_across_pages(self):
        human = self.thread({})
        human["comments"]["nodes"].append({"author": self.copilot})
        other = self.thread({"id": "another-bot"})
        for first, second, count, outcome in [
            ([human, other], [self.thread(self.copilot, True), self.thread(None)], 3, "pending"),
            ([human, other], [self.thread(self.copilot)], 3, "needs_attention"),
            ([self.thread(self.copilot)], [human, other], 3, "needs_attention"),
        ]:
            with self.subTest(first=first, second=second):
                result = self.handle(self.observe(first, second), request("pr_level"))
                self.assertEqual(result["outcome"], outcome)
                self.assertEqual(result["facts"]["unresolved_threads"]["value"], count)
                self.assertNotIn("receipt", result)

    def test_head_change_during_pagination_discards_partial_review(self):
        result = self.handle(self.observe([self.thread(self.copilot)], [], ADVANCED), request("pr_level"))
        self.assertEqual(result["outcome"], "pending")
        self.assertIsNone(result["facts"]["unresolved_threads"]["value"])

    def test_conflict_and_failed_current_head_take_precedence(self):
        for changes, reason in [({"mergeable": "CONFLICTING"}, "conflicts"),
                                ({"headRefOid": ADVANCED, "ci": "FAILURE"}, "CI failed")]:
            broker = self.observe([self.thread(self.copilot)], **changes)
            result = self.assert_attention(broker, request("pr_level"))
            self.assertIn(reason, result["summary"])

    def test_only_bound_authenticated_merge_completes_even_after_head_change(self):
        value = request("pr_level")
        broker = self.observe([self.thread(self.copilot)], headRefOid=ADVANCED, state="MERGED",
                              merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE})
        result = self.handle(broker, value)
        self.assertEqual(result["outcome"], "satisfied")
        receipt = result["receipt"]
        self.assertEqual(receipt["bindings"], gate.bindings(value))
        self.assertEqual(receipt["attestations"], ["opaque-provider-read-attempt-1"])
        self.assertEqual(receipt["evidence"]["head_oid"]["value"], ADVANCED)
        self.assertTrue(receipt["evidence"]["head_changed"]["value"])
        self.assertEqual(self.invoke(value)["outcome"], "needs_attention")
        broker["bindings"]["revision"] += 1
        self.assert_attention(broker, value)


class PrMergedTests(PrGateFixture):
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
        for policy in ("pr_level", "strict_ancestry"):
            with self.subTest(policy=policy):
                value = request(policy)
                pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE}, headRef=None)
                result = self.handle(self.observe_pr(pr, value=value), value)
                self.assertEqual(result["outcome"], "satisfied")
                self.assertEqual(result["receipt"], {"bindings": gate.bindings(value),
                    "evidence": {"head_oid": {"type": "string", "value": ACCEPTED}, "merge_oid": {"type": "string", "value": MERGE},
                                 "merged_at": {"type": "instant", "value": "2026-12-05T21:00:00Z"},
                                 "accepted_oid": {"type": "string", "value": ACCEPTED},
                                 "head_changed": {"type": "boolean", "value": False},
                                 "completion_policy": {"type": "string", "value": policy}},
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
        for policy in ("pr_level", "strict_ancestry"):
            value = request(policy)
            for change in changes:
                with self.subTest(policy=policy, change=change):
                    broker = self.broker([pr_event(pull_request(**{**merged, **change}))], value)
                    self.assertIn("error", broker)
                    self.assert_attention(broker, value)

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

    def test_completion_modes_for_identical_descendant_and_rewritten_heads(self):
        for policy in ("pr_level", "strict_ancestry"):
            for history in ("identical", "descendant", "rewrite"):
                for state in ("OPEN", "CLOSED", "MERGED"):
                    with self.subTest(policy=policy, history=history, state=state):
                        value = request(policy)
                        oid = ACCEPTED if history == "identical" else ADVANCED
                        pr = pull_request(headRefOid=oid, state=state, merged=state == "MERGED",
                                          mergedAt="2026-12-05T21:00:00Z" if state == "MERGED" else None,
                                          mergeCommit={"oid": MERGE} if state == "MERGED" else None)
                        events = [pr_event(pr)]
                        rejected = policy == "strict_ancestry" and history == "rewrite"
                        if policy == "strict_ancestry" and history != "identical":
                            events.append(history_event([ADVANCED, ACCEPTED if history == "descendant" else OTHER]))
                        if not rejected:
                            events.append(checks_event(oid))
                        broker = self.broker(events, value)
                        result = self.handle(broker, value)
                        expected = "needs_attention" if rejected or state == "CLOSED" else "satisfied" if state == "MERGED" else "pending"
                        self.assertEqual(result["outcome"], expected, result)
                        self.assertEqual(result["facts"]["accepted_oid"], {"type": "string", "value": ACCEPTED})
                        self.assertEqual(result["facts"]["head_changed"], {"type": "boolean", "value": history != "identical"})
                        self.assertEqual(result["facts"]["completion_policy"], {"type": "string", "value": policy})
                        if rejected:
                            for diagnostic in ("owner/repo#42", ACCEPTED, ADVANCED, "rebase", "force-push", "authorized", "resubmit"):
                                self.assertIn(diagnostic, result["summary"])
                        if expected == "satisfied":
                            evidence = result["receipt"]["evidence"]
                            self.assertEqual(evidence["accepted_oid"]["value"], ACCEPTED)
                            self.assertEqual(evidence["head_oid"]["value"], oid)
                            self.assertEqual(evidence["head_changed"]["value"], history != "identical")
                            self.assertEqual(evidence["completion_policy"]["value"], policy)
                            if policy == "pr_level" and history != "identical":
                                self.assertIn("merged head differs", result["summary"])
                        else:
                            self.assertNotIn("receipt", result)

    def test_absent_completion_policy_keeps_strict_legacy_ancestry(self):
        value = request()
        del value["context"]["completion_policy"]
        pr = pull_request(headRefOid=ADVANCED, state="MERGED", merged=True,
                          mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE})
        broker = self.broker([pr_event(pr), history_event([ADVANCED, ACCEPTED]), checks_event(ADVANCED)], value)
        result = self.handle(broker, value)
        self.assertEqual(result["outcome"], "satisfied")
        self.assertEqual(result["receipt"]["evidence"]["completion_policy"]["value"], "strict_ancestry")
        self.assert_attention(self.broker([pr_event(pr), history_event([ADVANCED, OTHER])], value), value)

    def test_invalid_completion_policies_and_input_overrides_are_rejected(self):
        for policy in (None, True, 1, "", "PR_LEVEL", "ancestry", [], {}):
            with self.subTest(policy=policy):
                value = request(policy)
                result = self.assert_attention(self.broker([], value), value)
                self.assertIn("completion policy", result["summary"])
        for policy in ("pr_level", "strict_ancestry"):
            value = request()
            value["inputs"]["completion_policy"] = policy
            self.assert_attention(self.broker([], value), value)

    def test_completion_capability_and_evidence_tampering_never_satisfies(self):
        pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z", mergeCommit={"oid": MERGE})
        for policy in ("pr_level", "strict_ancestry"):
            value = request(policy)
            original = self.observe_pr(pr, value=value)
            mutations = [
                ("bindings", "wait_id", "different-wait"), ("bindings", "repository", "/other.git"),
                ("bindings", "base", "other"), ("bindings", "head", "other"),
                ("evidence", "accepted_oid", OTHER), ("evidence", "completion_policy", "other"),
                ("evidence", "head_changed", True), ("evidence", "head_changed", 0),
                ("evidence", "head_oid", OTHER), ("evidence", "merge_oid", "bad"),
                ("evidence", "merged_at", "not-an-instant"), ("evidence", "extra", "unexpected"),
                ("observation", "accepted_oid", OTHER), ("observation", "completion_policy", "other"),
                ("observation", "head_changed", True), ("observation", "head_changed", 0),
                ("observation", "head_oid", OTHER)]
            for section, key, replacement in mutations:
                with self.subTest(policy=policy, section=section, key=key, replacement=replacement):
                    broker = copy.deepcopy(original)
                    target = broker["operation"]["observation"] if section == "observation" else broker[section]
                    target[key] = replacement
                    self.assert_attention(broker, value)
            for field in original["evidence"]:
                broker = copy.deepcopy(original)
                del broker["evidence"][field]
                self.assert_attention(broker, value)
            other_policy = request("strict_ancestry" if policy == "pr_level" else "pr_level")
            self.assert_attention(original, other_policy)
            changed_acceptance = copy.deepcopy(value)
            changed_acceptance["context"]["head_oid"] = OTHER
            self.assert_attention(original, changed_acceptance)
            broker = copy.deepcopy(original)
            broker["reference"] = ""
            value_with_capability = copy.deepcopy(value)
            value_with_capability["execution"]["capabilities"] = {"provider:read": broker}
            self.assertEqual(self.invoke(value_with_capability)["outcome"], "needs_attention")
            for key in ("accepted_oid", "completion_policy", "head_changed"):
                broker = copy.deepcopy(original)
                del broker["operation"]["observation"][key]
                self.assert_attention(broker, value)
            result = self.handle(original, value)
            self.assertEqual(result["receipt"]["attestations"], ["opaque-provider-read-attempt-1"])

    def test_boolean_facts_do_not_coerce_numbers_or_strings(self):
        for value in (True, False, None, 0, 1, "false", []):
            with self.subTest(value=value):
                self.assertEqual(gate.facts({"head_changed": value})["head_changed"],
                                 {"type": "boolean", "value": value if type(value) is bool else None})

    def test_pr_level_deleted_rewritten_source_head_never_uses_local_git(self):
        value = request("pr_level")
        pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z",
                          mergeCommit={"oid": MERGE}, headRefOid=ADVANCED, headRef=None,
                          headRepository={"nameWithOwner": "contributor/fork"})
        value["context"]["provider"]["head_repository"] = "contributor/fork"
        events = [pr_event(pr), checks_event(ADVANCED, owner="contributor", name="fork")]
        def run(argv, **kwargs):
            self.assertEqual(argv, ["gh", "api", "graphql", "--hostname", "github.com", "--input", "-"])
            expected = events.pop(0)
            self.assertEqual(json.loads(kwargs["input"]), expected["request"])
            return subprocess.CompletedProcess(argv, 0, json.dumps(expected["response"]), "")
        with mock.patch.object(gate.subprocess, "run", side_effect=run):
            broker = gate.observe(value)
        self.assertEqual(events, [])
        value["execution"]["capabilities"] = {"provider:read": {**broker, "reference": "attempt-receipt"}}
        result = gate.handle(value)
        self.assertEqual(result["outcome"], "satisfied", result)
        self.assertEqual(result["receipt"]["evidence"]["head_oid"]["value"], ADVANCED)
        self.assertEqual(result["receipt"]["evidence"]["accepted_oid"]["value"], ACCEPTED)

    def test_legacy_display_override_selects_facts_without_losing_completion_evidence(self):
        legacy = {key: kind for key, kind in gate.FIELDS.items()
                  if key not in ("accepted_oid", "head_changed", "completion_policy")}
        for policy in ("pr_level", "strict_ancestry"):
            with self.subTest(policy=policy):
                value = request(policy)
                value["context"]["display_fields"] = legacy
                pr = pull_request(state="MERGED", merged=True, mergedAt="2026-12-05T21:00:00Z",
                                  mergeCommit={"oid": MERGE}, headRefOid=ADVANCED)
                events = [pr_event(pr)]
                if policy == "strict_ancestry":
                    events.append(history_event([ADVANCED, ACCEPTED]))
                events.append(checks_event(ADVANCED))
                broker = self.broker(events, value)
                value["execution"]["capabilities"] = {"provider:read": {**broker, "reference": "attempt-receipt"}}
                result = self.invoke(value)
                self.assertEqual(result["outcome"], "satisfied")
                self.assertEqual(set(result["facts"]), set(legacy))
                self.assertEqual(result["receipt"]["evidence"]["accepted_oid"]["value"], ACCEPTED)
                self.assertEqual(result["receipt"]["evidence"]["completion_policy"]["value"], policy)
                self.assertEqual(result["receipt"]["evidence"]["head_changed"], {"type": "boolean", "value": True})
                self.assertEqual(result["receipt"]["attestations"], ["attempt-receipt"])
                if policy == "pr_level":
                    self.assertIn("merged head differs", result["summary"])
                else:
                    broker = self.broker([pr_event(pr), history_event([ADVANCED, OTHER])], value)
                    value["execution"]["capabilities"] = {"provider:read": broker}
                    result = self.invoke(value)
                    self.assertEqual(result["outcome"], "needs_attention")
                    self.assertEqual(set(result["facts"]), set(legacy))
                    self.assertIn(ACCEPTED, result["summary"])
                    self.assertIn(ADVANCED, result["summary"])

    def test_invalid_trusted_display_fields_are_rejected(self):
        for fields in (None, [], {"state": "integer"}, {"head_changed": "integer"}, {"unexpected": "string"}):
            with self.subTest(fields=fields):
                value = request()
                value["context"]["display_fields"] = fields
                self.assertIn("display fields", self.broker([], value)["error"])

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
