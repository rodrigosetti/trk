#!/usr/bin/env python3
"""Local landing acceptance cases, using isolated real repositories/worktrees."""
import copy
import hashlib
import json
import os
from pathlib import Path
import runpy
import shlex
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
HANDLER = ROOT / "bundles/standard/bin/local-merged"


class LocalMergedTests(unittest.TestCase):
    def setUp(self):
        # Keep every test artifact inside the recorded issue workspace, not /tmp.
        self.temporary = tempfile.TemporaryDirectory(prefix=".local-merged-test-", dir=ROOT)
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name).resolve()
        self.primary = self.directory / "primary"
        self.issue = self.directory / "issue"
        self.issue_id = "08md2"
        self.branch = f"trk/{self.issue_id}"
        self.primary.mkdir()
        self.git(self.primary, "init", "-b", "main")
        self.git(self.primary, "config", "user.name", "Gate acceptance")
        self.git(self.primary, "config", "user.email", "gate@example.invalid")
        self.git(self.primary, "config", "commit.gpgsign", "false")
        self.commit(self.primary, "shared", "original\n")
        self.initial = self.oid(self.primary)
        self.git(self.primary, "worktree", "add", "-b", self.branch, str(self.issue))
        self.accepted = self.commit(self.issue, "issue-only", "accepted\n")
        self.operation = self.primary / ".git" / "landing-operation"
        self.marker = self.directory / "verification-count"
        def identity(path):
            info = path.stat()
            return f"{info.st_dev}:{info.st_ino}"

        self.request = {
            "protocol": "gate-v1", "inputs": {},
            "context": {"repository": str((self.primary / ".git").resolve()),
                        "repository_id": "local-checkout", "git_identity": identity(self.primary / ".git"),
                        "worktree_identity": identity(self.issue),
                        "primary_worktree": str(self.primary), "worktree": str(self.issue),
                        "branch": self.branch, "base": "main", "head": self.branch,
                        "head_oid": self.accepted,
                        "verify": "", "policy": {"delivery": "local"},
                        "operation_dir": str(self.operation)},
            "execution": {"issue": self.issue_id, "wait_id": "wait-1", "revision": 7,
                          "attempt_id": "attempt-1", "definition_fingerprint": "sha256:definition",
                          "timeout_ms": 30000, "started_at": "2026-12-07T00:00:00Z"}}

    def git(self, worktree, *args):
        environment = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        result = subprocess.run(["git", "-C", str(worktree), *args], text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=environment)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout.strip()

    def oid(self, worktree, ref="HEAD"):
        return self.git(worktree, "rev-parse", ref)

    def commit(self, worktree, name, content):
        (worktree / name).write_text(content)
        self.git(worktree, "add", name)
        self.git(worktree, "commit", "-m", name)
        return self.oid(worktree)

    def invoke(self, request=None, broker=True, crash_stage=None, environment=None):
        request = self.request if request is None else request
        arguments = [str(HANDLER)] + (["--reconcile"] if broker else [])
        if crash_stage:
            # Interrupt a real broker after its preceding durable stage. In the
            # published case Git publication has finished, but the ACK has not.
            wrapper = """
import json, os, runpy, subprocess, sys
original = os.replace
stage = sys.argv[1]
handler = sys.argv[2]
if stage == 'committed':
    original_run = subprocess.run
    def interrupt_merge(*args, **kwargs):
        result = original_run(*args, **kwargs)
        if '--ff-only' in args[0] and result.returncode == 0:
            os._exit(91)
        return result
    subprocess.run = interrupt_merge
def interrupt(source, destination):
    if str(destination).endswith('/operation.json'):
        with open(source) as stream:
            record = json.load(stream)
        if record.get('stage') == stage:
            os._exit(91)
    return original(source, destination)
os.replace = interrupt
sys.argv = [handler, '--reconcile']
runpy.run_path(handler, run_name='__main__')
"""
            arguments = [sys.executable, "-c", wrapper, crash_stage, str(HANDLER)]
        result = subprocess.run(arguments, input=json.dumps(request), text=True,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                env={**os.environ, **(environment or {})})
        if crash_stage:
            self.assertEqual(result.returncode, 91, result.stderr + result.stdout)
            return None
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def ledger(self):
        return json.loads((self.operation / "operation.json").read_text())

    def verify_counter(self, suffix=""):
        self.request["context"]["verify"] = "printf x >> " + shlex.quote(str(self.marker)) + ("; " + suffix if suffix else "")

    def present(self, capability):
        request = copy.deepcopy(self.request)
        if "error" not in capability:
            capability = {**capability, "reference": "opaque-attempt-reference"}
        request["execution"]["capabilities"] = {"branch:land": capability}
        return self.invoke(request, broker=False)

    def assert_landed(self, capability):
        self.assertNotIn("error", capability, capability)
        proof = capability["evidence"]
        self.assertEqual(proof["accepted_oid"], self.accepted)
        self.assertEqual(proof["verified_oid"], self.oid(self.primary))
        self.assertEqual(proof["published_oid"], self.oid(self.primary))
        self.assertEqual(self.git(self.primary, "status", "--porcelain"), "")
        result = self.present(capability)
        self.assertEqual(result["outcome"], "satisfied", result)
        self.assertEqual(result["receipt"]["attestations"], ["opaque-attempt-reference"])
        self.assertEqual(set(result["receipt"]["bindings"]), {"wait_id", "revision", "repository_id", "repository", "base", "head"})
        self.assertEqual(result["receipt"]["evidence"],
                         {key: {"type": "string", "value": value} for key, value in proof.items()})

    def assert_blocked(self, capability):
        self.assertIn("error", capability, capability)
        result = self.present(capability)
        self.assertEqual(result["outcome"], "needs_attention", result)
        self.assertNotIn("receipt", result)
        self.assertIsInstance(result["facts"]["stage"]["value"], str)

    def test_empty_verification_still_lands(self):
        self.assert_landed(self.invoke())
        self.assertEqual(self.ledger()["verification_result"], 0)
        self.assertEqual(self.ledger()["verification"], "sha256:" + hashlib.sha256(b'""').hexdigest())

    def test_integrates_current_base_and_verifies_combined_tree(self):
        base = self.commit(self.primary, "base-only", "current base\n")
        self.request["context"]["verify"] = (
            f'test -f base-only && test -f issue-only && test "$(git branch --show-current)" = {shlex.quote(self.branch)}'
        )
        capability = self.invoke()
        self.assert_landed(capability)
        self.assertEqual(capability["evidence"]["base_oid"], base)
        self.assertEqual(self.git(self.issue, "show", "-s", "--format=%P", "HEAD").split(), [self.accepted, base])
        self.assertTrue((self.primary / "base-only").exists())
        self.assertTrue((self.primary / "issue-only").exists())

    def test_nonzero_verification_including_75_never_lands(self):
        self.request["context"]["verify"] = "exit 75"
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertEqual(self.ledger()["verification_result"], 75)
        self.assertIn("75", self.ledger()["error"])

    def test_ordinary_verification_failure_never_lands(self):
        self.request["context"]["verify"] = "exit 2"
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertEqual(self.ledger()["verification_result"], 2)

    def test_verification_failure_retains_only_bounded_output_tail(self):
        self.request["context"]["verify"] = "printf initial-marker; printf '%02048d' 0; printf final-marker >&2; exit 75"
        capability = self.invoke()
        self.assert_blocked(capability)
        self.assertIn("Verification exited 75", capability["error"])
        self.assertIn("final-marker", capability["error"])
        self.assertIn("last 1024 of", capability["error"])
        self.assertNotIn("initial-marker", capability["error"])
        self.assertLess(len(capability["error"].encode()), 1400)
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_opaque_shell_verification(self):
        self.verify_counter("test \"$((2 + 3))\" = 5; printf 'not JSON\\n'")
        self.assert_landed(self.invoke())
        self.assertEqual(self.marker.read_text(), "x")

    def test_base_movement_during_verification_refuses_stale_landing(self):
        self.request["context"]["verify"] = "git -C " + shlex.quote(str(self.primary)) + " commit --allow-empty -m concurrent"
        self.assert_blocked(self.invoke())
        self.assertNotEqual(self.oid(self.primary), self.initial)
        self.assertNotEqual(self.oid(self.primary), self.accepted)
        self.assertFalse((self.primary / "issue-only").exists())
        self.assertEqual(self.ledger()["verification_result"], 0)

    def test_publication_crash_recovery_does_not_reverify_or_land_new_issue_commits(self):
        self.verify_counter()
        self.invoke(crash_stage="published")
        ledger = self.ledger()
        self.assertEqual(ledger["stage"], "publishing")
        self.assertEqual(ledger["verification_result"], 0)
        self.assertEqual(self.oid(self.primary), ledger["verified_oid"])
        new_issue = self.commit(self.issue, "not-accepted", "do not land\n")
        self.request["execution"].update(attempt_id="attempt-2", recovery=True)
        capability = self.invoke()
        self.assertNotIn("error", capability, capability)
        self.assertEqual(capability["evidence"]["verified_oid"], ledger["verified_oid"])
        self.assertEqual(capability["evidence"]["published_oid"], ledger["verified_oid"])
        self.assertEqual(self.marker.read_text(), "x")
        self.assertEqual(self.oid(self.issue), new_issue)
        self.assertFalse((self.primary / "not-accepted").exists())
        self.assertEqual(self.present(capability)["outcome"], "satisfied")

    def test_committed_crash_recovery_needs_no_custom_checkout_locks(self):
        self.verify_counter()
        self.invoke(crash_stage="committed")
        ledger = self.ledger()
        self.assertEqual(ledger["stage"], "publishing")
        self.assertEqual(self.oid(self.primary), ledger["verified_oid"])
        self.assertEqual(self.git(self.primary, "status", "--porcelain"), "")
        for name in ("HEAD.lock", "index.lock"):
            self.assertFalse((self.primary / ".git" / name).exists())
        self.request["execution"].update(attempt_id="attempt-2", recovery=True)
        self.assert_landed(self.invoke())
        self.assertEqual(self.marker.read_text(), "x")

    def test_recovery_refuses_later_base_revision(self):
        self.verify_counter()
        self.invoke(crash_stage="committed")
        advanced = self.commit(self.primary, "later-base", "later\n")
        self.request["execution"].update(attempt_id="attempt-2", recovery=True)
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), advanced)
        self.assertEqual(self.marker.read_text(), "x")

    def at_publication(self, action):
        # Interleave a real writer after the initial publication preflight.
        broker = runpy.run_path(str(HANDLER))["reconcile"]
        namespace = broker.__globals__
        original = namespace["record"]
        def record(directory, ledger, stage, **values):
            original(directory, ledger, stage, **values)
            if stage == "publishing":
                action()
        namespace["record"] = record
        return broker(self.request)

    def test_base_moves_after_preflight_refuse_stale_publication(self):
        for movement in ("divergent", "ancestor"):
            with self.subTest(movement=movement):
                if movement == "ancestor":
                    # Separate operation and fresh clean primary, sharing only
                    # this test's disposable repository.
                    self.git(self.primary, "switch", "-c", "ancestor-base", self.initial)
                    self.request["context"]["base"] = "ancestor-base"
                    self.operation = self.primary / ".git" / "ancestor-operation"
                    self.request["context"]["operation_dir"] = str(self.operation)
                    middle = self.accepted
                    self.accepted = self.commit(self.issue, "verified-tip", "tip\n")
                    self.request["context"]["head_oid"] = self.accepted
                moved = []
                def writer():
                    if movement == "ancestor":
                        self.git(self.primary, "merge", "--ff-only", middle)
                        moved.append(middle)
                    else:
                        moved.append(self.commit(self.primary, "external", "external\n"))
                self.assert_blocked(self.at_publication(writer))
                self.assertEqual(self.oid(self.primary), moved[0])
                self.assertEqual(self.git(self.primary, "status", "--porcelain"), "")
                self.assertFalse((self.primary / "verified-tip").exists())
                if movement == "divergent":
                    self.assertFalse((self.primary / "issue-only").exists())

    def test_dirty_checkout_after_preflight_preserves_user_edits(self):
        def writer():
            (self.primary / "shared").write_text("user edits\n")
        self.assert_blocked(self.at_publication(writer))
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertEqual((self.primary / "shared").read_text(), "user edits\n")
        self.assertFalse((self.primary / "issue-only").exists())

    def test_publication_disables_hooks(self):
        hook = self.primary / ".git/hooks/post-merge"
        hook.write_text("#!/bin/sh\nprintf ran > " + shlex.quote(str(self.marker)) + "\nexit 1\n")
        hook.chmod(0o755)
        self.assert_landed(self.invoke())
        self.assertFalse(self.marker.exists())

    def test_publication_refuses_ignored_primary_collision(self):
        (self.primary / ".git/info/exclude").write_text("issue-only\n")
        local = self.primary / "issue-only"
        local.write_text("private bytes\n")
        self.assert_blocked(self.invoke())
        self.assertEqual(local.read_text(), "private bytes\n")
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_publication_does_not_report_success_for_later_tip(self):
        broker = runpy.run_path(str(HANDLER))["reconcile"]
        namespace = broker.__globals__
        original = namespace["git"]
        moved = []
        def git(worktree, *args, **kwargs):
            result = original(worktree, *args, **kwargs)
            if "--ff-only" in args and result.returncode == 0:
                moved.append(self.commit(self.primary, "external", "later\n"))
            return result
        namespace["git"] = git
        self.assert_blocked(broker(self.request))
        self.assertEqual(self.oid(self.primary), moved[0])
        self.assertNotIn("published_oid", self.ledger())

    def test_interrupted_verification_never_reexecutes_during_recovery(self):
        self.verify_counter()
        self.invoke(crash_stage="verified")
        self.assertEqual(self.ledger()["stage"], "verifying")
        self.request["execution"].update(attempt_id="attempt-2", recovery=True)
        self.assert_blocked(self.invoke())
        self.assertEqual(self.marker.read_text(), "x")
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_recovery_without_ledger_does_not_mutate(self):
        self.request["execution"]["recovery"] = True
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertEqual(self.oid(self.issue), self.accepted)

    def test_merge_conflict_aborts_only_own_merge(self):
        self.accepted = self.commit(self.issue, "shared", "issue change\n")
        self.request["context"]["head_oid"] = self.accepted
        base = self.commit(self.primary, "shared", "base change\n")
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.issue), self.accepted)
        self.assertEqual(self.oid(self.primary), base)
        self.assertEqual(self.git(self.issue, "status", "--porcelain"), "")
        merge_head = Path(self.git(self.issue, "rev-parse", "--path-format=absolute", "--git-path", "MERGE_HEAD"))
        self.assertFalse(merge_head.exists())

    def test_existing_unrelated_merge_is_not_aborted(self):
        merge_head = Path(self.git(self.issue, "rev-parse", "--path-format=absolute", "--git-path", "MERGE_HEAD"))
        merge_head.write_text(self.initial + "\n")
        self.assert_blocked(self.invoke())
        self.assertEqual(merge_head.read_text(), self.initial + "\n")

    def test_dirty_primary_is_untouched(self):
        (self.primary / "shared").write_text("user changes\n")
        self.assert_blocked(self.invoke())
        self.assertEqual((self.primary / "shared").read_text(), "user changes\n")
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertEqual(self.oid(self.issue), self.accepted)

    def test_dirty_issue_is_untouched(self):
        (self.issue / "untracked").write_text("user changes\n")
        self.assert_blocked(self.invoke())
        self.assertEqual((self.issue / "untracked").read_text(), "user changes\n")
        self.assertEqual(self.oid(self.primary), self.initial)

    def assert_ignored_collision_blocked(self, fast_forward=False):
        if fast_forward:
            self.git(self.primary, "merge", "--ff-only", self.branch)
        base = self.commit(self.primary, "local-settings.json", "incoming tracked bytes\n")
        (self.primary / ".git/info/exclude").write_text("local-settings.json\n")
        local = self.issue / "local-settings.json"
        original = b"private local bytes\n"
        local.write_bytes(original)
        self.assertEqual(self.git(self.issue, "check-ignore", "local-settings.json"), "local-settings.json")
        self.verify_counter()

        self.assert_blocked(self.invoke())

        self.assertEqual(local.read_bytes(), original)
        self.assertEqual(self.oid(self.primary, "refs/heads/main"), base)
        self.assertEqual(self.oid(self.issue, f"refs/heads/{self.branch}"), self.accepted)
        self.assertFalse(self.marker.exists())
        self.assertEqual(self.ledger()["stage"], "accepted")
        self.assertNotIn("verification_result", self.ledger())
        self.assertNotIn("published_oid", self.ledger())
        self.assertEqual(self.git(self.issue, "status", "--porcelain"), "")

    def test_ignored_collision_blocks_diverged_integration(self):
        self.assert_ignored_collision_blocked()

    def test_ignored_collision_blocks_fast_forward_integration(self):
        self.assert_ignored_collision_blocked(fast_forward=True)

    def test_noncolliding_ignored_file_survives_landing(self):
        self.commit(self.primary, "base-only", "incoming base bytes\n")
        (self.primary / ".git/info/exclude").write_text("local-settings.json\n")
        local = self.issue / "local-settings.json"
        original = b"private local bytes\n"
        local.write_bytes(original)
        self.verify_counter()

        self.assert_landed(self.invoke())

        self.assertEqual(local.read_bytes(), original)
        self.assertEqual(self.marker.read_text(), "x")
        self.assertEqual((self.primary / "base-only").read_text(), "incoming base bytes\n")

    def test_wrong_primary_branch_is_not_switched(self):
        self.git(self.primary, "switch", "-c", "other")
        self.assert_blocked(self.invoke())
        self.assertEqual(self.git(self.primary, "branch", "--show-current"), "other")

    def test_wrong_issue_branch_is_not_switched(self):
        self.git(self.issue, "switch", "-c", "other-issue")
        self.assert_blocked(self.invoke())
        self.assertEqual(self.git(self.issue, "branch", "--show-current"), "other-issue")

    def test_primary_ref_diverged_from_checkout_is_not_overwritten(self):
        self.git(self.primary, "update-ref", "refs/heads/main", self.accepted, self.initial)
        self.assert_blocked(self.invoke())
        self.assertEqual((self.primary / "shared").read_text(), "original\n")
        self.assertFalse((self.primary / "issue-only").exists())

    def test_unexpected_issue_commit_requires_new_acceptance(self):
        unexpected = self.commit(self.issue, "unexpected", "new revision\n")
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.issue), unexpected)
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_verification_cannot_commit_an_unverified_revision(self):
        self.request["context"]["verify"] = "git commit --allow-empty -m unexpected"
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertFalse(self.ledger()["verification_valid"])
        self.assert_blocked(self.invoke())

    def test_recorded_worktree_cannot_fall_back_to_primary(self):
        self.request["context"]["worktree"] = str(self.primary)
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_non_root_directory_is_not_an_issue_worktree(self):
        nested = self.issue / "nested"
        nested.mkdir()
        self.request["context"]["worktree"] = str(nested)
        self.assert_blocked(self.invoke())

    def test_same_paths_do_not_authorize_another_checkout_or_its_evidence(self):
        capability = self.invoke()
        self.assert_landed(capability)
        self.request["context"]["repository_id"] = "other-checkout"
        self.assertEqual(self.present(capability)["outcome"], "needs_attention")
        self.assert_blocked(self.invoke())

    def test_common_directory_replaced_during_verification_blocks_publication(self):
        common = shlex.quote(str(self.primary / ".git"))
        self.request["context"]["verify"] = f"mv {common} {common}.saved && cp -R {common}.saved {common}"
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_changed_policy_cannot_reuse_operation_receipt(self):
        self.assert_landed(self.invoke())
        self.request["context"]["policy"] = {"delivery": "different"}
        self.assert_blocked(self.invoke())

    def test_user_inputs_are_rejected_before_mutation(self):
        self.request["inputs"] = {"verify": "touch unwanted"}
        self.assert_blocked(self.invoke())
        self.assertEqual(self.oid(self.primary), self.initial)
        self.assertFalse(self.operation.exists())

    def test_inherited_git_environment_cannot_redirect_landing(self):
        self.request["context"]["verify"] = f'test "$(git branch --show-current)" = {shlex.quote(self.branch)}'
        capability = self.invoke(environment={
            "GIT_DIR": str(self.primary / ".git"), "GIT_WORK_TREE": str(self.primary),
            "GIT_INDEX_FILE": str(self.directory / "hostile-index"),
            "GIT_COMMON_DIR": str(self.directory / "nonexistent"),
            "GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.worktree",
            "GIT_CONFIG_VALUE_0": str(self.directory)})
        self.assert_landed(capability)
        self.assertFalse((self.directory / "hostile-index").exists())

    def test_existing_primary_index_lock_is_not_removed(self):
        lock = self.primary / ".git" / "index.lock"
        lock.write_text("owned by another Git writer")
        self.assert_blocked(self.invoke())
        self.assertEqual(lock.read_text(), "owned by another Git writer")
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_primary_becoming_dirty_during_verify_is_not_overwritten(self):
        self.request["context"]["verify"] = "printf user-change > " + shlex.quote(str(self.primary / "shared"))
        self.assert_blocked(self.invoke())
        self.assertEqual((self.primary / "shared").read_text(), "user-change")
        self.assertEqual(self.oid(self.primary), self.initial)

    def test_handler_requires_broker_reference_and_exact_evidence(self):
        self.assertEqual(self.invoke(broker=False)["outcome"], "needs_attention")
        capability = self.invoke()
        request = copy.deepcopy(self.request)
        request["execution"]["capabilities"] = {"branch:land": capability}
        self.assertEqual(self.invoke(request, broker=False)["outcome"], "needs_attention")
        capability["evidence"]["accepted_oid"] = self.initial
        self.assertEqual(self.present(capability)["outcome"], "needs_attention")


if __name__ == "__main__":
    unittest.main()
