"""Release guard edge cases; no compiler, network, or publication."""

from contextlib import chdir
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import shlex
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import release


class ReleaseFixture(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(self.temporary.cleanup)
        self.cwd = chdir(self.temporary.name)
        self.cwd.__enter__()
        self.addCleanup(self.cwd.__exit__, None, None, None)
        self.enterContext(patch.dict(os.environ, {
            "HOME": self.temporary.name, "TRK_HOME": self.temporary.name + "/.trk",
            "PATH": os.environ["PATH"], "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "Release Test", "GIT_COMMITTER_NAME": "Release Test",
            "GIT_AUTHOR_EMAIL": "test@example.invalid", "GIT_COMMITTER_EMAIL": "test@example.invalid",
        }, clear=True))
        Path("Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n')
        Path("CHANGELOG.md").write_text(
            "# Changelog\n\n## 0.1.0 — release pending\n\nCurrent release notes.\n"
            "\n## 0.0.1 — old\n\nOld notes must not leak.\n"
        )
        release.run("git", "init", "--quiet", "-b", "main")
        self.land()

    def land(self):
        release.run("git", "add", "Cargo.toml", "CHANGELOG.md")
        release.run("git", "commit", "--quiet", "-m", "fixture")
        release.run("git", "update-ref", "refs/remotes/origin/main", "HEAD")
        return release.run("git", "rev-parse", "HEAD")

    def make_archives(self):
        data = release.read_plan()
        for target in release.TARGETS:
            name = release.archive_name(data, target)
            body = json.dumps(release.metadata(data, target)).encode()
            with tarfile.open(release.DIST / name, "w:gz") as archive:
                member = tarfile.TarInfo(name.removesuffix(".tar.gz") + "/RELEASE.json")
                member.size = len(body)
                archive.addfile(member, io.BytesIO(body))
        return data


class ReleaseTests(ReleaseFixture):
    def test_matching_tag_and_manual_plan_include_only_current_notes(self):
        for tag in ["v0.1.0", ""]:
            with self.subTest(tag=tag):
                release.plan(tag)
                data = release.read_plan()
                self.assertEqual(data["tag"], "v0.1.0")
                self.assertEqual(data["commit"], release.run("git", "rev-parse", "HEAD"))
                notes = (release.DIST / "release-notes.md").read_text()
                self.assertIn("Current release notes.", notes)
                self.assertNotIn("Old notes must not leak.", notes)
                self.assertIn(data["commit"], notes)

    def test_untagged_rehearsal_does_not_ship_previous_project_notes(self):
        Path("CHANGELOG.md").write_text(
            "## Unreleased\n\nPer-user trial.\n\n## 0.1.0 — old\n\nProject trial.\n"
        )
        release.plan("")
        notes = (release.DIST / "release-notes.md").read_text()
        self.assertIn("Per-user trial.", notes)
        self.assertNotIn("Project trial.", notes)
        with self.assertRaisesRegex(ValueError, "Unreleased"):
            release.plan("v0.1.0")

    def test_mismatched_version_and_missing_v_are_rejected_before_build(self):
        for tag in ["v0.2.0", "0.1.0", "v0.1.0-rc.1", "v0.1.0\nmalicious"]:
            with self.subTest(tag=tag):
                with self.assertRaisesRegex(ValueError, "does not match Cargo"):
                    release.plan(tag)
                self.assertFalse(release.DIST.exists())

    def test_missing_release_notes_are_rejected(self):
        Path("CHANGELOG.md").write_text("# Changelog\n\n## 0.0.1\nOld\n")
        with self.assertRaisesRegex(ValueError, "no section for 0.1.0"):
            release.plan("v0.1.0")

    def test_missing_target_cannot_produce_checksums(self):
        release.plan("")
        data = self.make_archives()
        (release.DIST / release.archive_name(data, next(iter(release.TARGETS)))).unlink()
        with self.assertRaisesRegex(ValueError, "exactly both"):
            release.assemble()
        self.assertFalse((release.DIST / "SHA256SUMS").exists())

    def test_wrong_commit_manifest_cannot_produce_checksums(self):
        release.plan("")
        data = release.read_plan()
        plan = release.DIST / "plan.json"
        plan.write_text(json.dumps(dict(data, commit="0" * 40)))
        self.make_archives()
        plan.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "metadata does not match"):
            release.assemble()
        self.assertFalse((release.DIST / "SHA256SUMS").exists())

    def test_checksums_cover_both_exact_archive_bytes(self):
        release.plan("")
        self.make_archives()
        release.assemble()
        rows = (release.DIST / "SHA256SUMS").read_text().splitlines()
        self.assertEqual({row.split("  ")[1] for row in rows},
                         {path.name for path in release.DIST.glob("*.tar.gz")}
                         | {"install-release.sh", "CHANGELOG.md"})
        for row in rows:
            digest, name = row.split("  ")
            self.assertEqual(digest, hashlib.sha256((release.DIST / name).read_bytes()).hexdigest())


class WorkflowTests(ReleaseFixture):
    """Exercise the workflow entry points against private Git history and offline REST state."""

    def setUp(self):
        super().setUp()
        self.head = release.run("git", "rev-parse", "HEAD")
        os.environ.update(GITHUB_REPOSITORY=release.REPO, GITHUB_REF="refs/heads/main",
                          GITHUB_EVENT_NAME="workflow_dispatch", GITHUB_SHA=self.head,
                          GITHUB_OUTPUT="output", RELEASE_ACTION="publish",
                          GITHUB_RUN_ID="42", GITHUB_RUN_ATTEMPT="1")
        self.releases = []
        self.tags = {}
        self.writes = []
        self.enterContext(patch.object(release, "api", self.api))

    def api(self, path, *, method="GET", body=None, paginate=False, asset=None):
        if method != "GET":
            self.writes.append((method, path))
        if path == "releases?per_page=100" and paginate:
            return [[item] for item in self.releases]
        if path == "git/ref/heads/main":
            return {"object": {"sha": self.head}}
        if path.startswith("git/matching-refs/tags/"):
            return [{"ref": f"refs/tags/{tag}", "object": {"type": "tag", "sha": obj["sha"]}}
                    for tag, obj in self.tags.items()]
        if path == "git/tags" and method == "POST":
            self.obj = dict(body, sha="a" * 40,
                            object={"type": body["type"], "sha": body["object"]})
            return self.obj
        if path.startswith("git/tags/"):
            return next(obj for obj in self.tags.values() if obj["sha"] == path.split("/")[-1])
        if path == "git/refs" and method == "POST":
            tag = self.obj["tag"]
            self.assertEqual(body, {"ref": f"refs/tags/{tag}", "sha": self.obj["sha"]})
            if tag in self.tags:
                raise ValueError("ref already exists")
            release.run("git", "tag", "-a", tag, self.obj["object"]["sha"], "-m", self.obj["message"])
            self.tags[tag] = self.obj
            return body
        if path == "releases" and method == "POST":
            self.assertTrue(body["draft"])
            self.assertIn(body["tag_name"], self.tags)
            self.releases.append(dict(body, id=len(self.releases) + 100, assets=[], html_url="offline"))
            return self.releases[-1]
        item = self.releases[-1]
        endpoint = f"releases/{item['id']}"
        if path == endpoint:
            if method == "PATCH":
                self.assertTrue(item["draft"])
                self.assertEqual(body, {"draft": False})
                item.update(body)
            return item
        if asset and path == f"{endpoint}/assets?name={asset.name}" and method == "POST":
            item["assets"].append({"name": asset.name, "state": "uploaded",
                                   "digest": "sha256:" + release.digest(asset)})
            return item["assets"][-1]
        self.fail(f"unexpected request: {method} {path}")

    def prepare(self, version="1.4.0", changes="- New work."):
        Path("Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')
        Path("CHANGELOG.md").write_text(
            f"# Changes\n\n## Unreleased\n\n{changes}\n\n## 0.1.0\n\nOriginal notes.\n")
        self.head = os.environ["GITHUB_SHA"] = self.land()
        for path in release.DIST.glob("*.tar.gz"):
            path.unlink()
        self.assemble()

    def assemble(self):
        release.plan("", workflow=True)
        self.make_archives()
        release.assemble()

    def test_skips_versions_and_publishes_only_deltas_across_releases(self):
        first = "- First.\n  More details."
        self.prepare("1.4.0", first)
        release.publish()
        self.assertEqual(self.tags["v1.4.0"]["object"], {"type": "commit", "sha": self.head})
        self.assertEqual(release.run("git", "cat-file", "-t", "v1.4.0"), "tag")
        self.assertFalse(self.releases[-1]["prerelease"])
        self.prepare("2.9.1-rc.1", "- Second.\n" + first)
        release.publish()
        self.assertTrue(self.releases[-1]["prerelease"])
        self.assertNotIn("First.", self.releases[-1]["body"])
        self.prepare("2.9.3", first + "\n- Second.\n- Third.")
        release.publish()
        latest = self.releases[-1]
        self.assertFalse(latest["draft"])
        self.assertEqual(latest["target_commitish"], self.head)
        for fragment in (self.head, "- Third.", "--version 2.9.3"):
            self.assertIn(fragment, latest["body"])
        for fragment in ("First.", "Second.", "rehearsal", "Original notes."):
            self.assertNotIn(fragment, latest["body"])
        self.assertEqual({asset["name"] for asset in latest["assets"]},
                         {"CHANGELOG.md", "install-release.sh", "SHA256SUMS",
                          *(f"trk-2.9.3-{target}.tar.gz" for target in release.TARGETS)})
        self.assertEqual((release.DIST / "CHANGELOG.md").read_text(),
                         "# Changes\n\n## Unreleased\n\n## 2.9.3\n\n- Third.\n\n"
                         "## 2.9.1-rc.1\n\n- Second.\n\n## 1.4.0\n\n" + first +
                         "\n\n## 0.1.0\n\nOriginal notes.\n")
        self.assertIn("## Unreleased\n\n" + first, Path("CHANGELOG.md").read_text())

    def test_missing_or_rewritten_history_fails_closed(self):
        self.prepare()
        release.publish()
        with self.assertRaisesRegex(ValueError, "no new Unreleased"):
            self.prepare("1.5.0")
        with self.assertRaisesRegex(ValueError, "changed or disappeared"):
            self.prepare("1.6.0", "- Replacement.")
        self.assertEqual(list(self.tags), ["v1.4.0"])

    def test_manual_release_history_must_survive_the_next_candidate(self):
        release.run("git", "tag", "-a", "v0.1.0", "-m", "manual")
        self.releases.append({"tag_name": "v0.1.0", "draft": False})
        Path("Cargo.toml").write_text('[workspace.package]\nversion = "1.0.0"\n')
        prefix = "# Changes\n\n## Unreleased\n\n- New work.\n\n"
        historical = "## 0.1.0 — released\n\nCurrent release notes.\n"
        Path("CHANGELOG.md").write_text(prefix + historical)
        self.head = os.environ["GITHUB_SHA"] = self.land()
        self.assemble()
        self.assertIn(historical, (release.DIST / "CHANGELOG.md").read_text())
        self.assertNotIn("Current release notes.", (release.DIST / "release-notes.md").read_text())
        for replacement in ("", "## 0.1.0\n\nEdited.\n", historical + historical):
            Path("CHANGELOG.md").write_text(prefix + replacement)
            self.head = os.environ["GITHUB_SHA"] = self.land()
            with self.subTest(replacement=replacement), self.assertRaisesRegex(
                    ValueError, "published section|duplicate section"):
                release.plan("", workflow=True)
        self.assertFalse(self.writes)

    def test_automatic_release_cannot_replay_promoted_notes(self):
        self.prepare()
        release.publish()
        Path("Cargo.toml").write_text('[workspace.package]\nversion = "1.5.0"\n')
        for heading in ("", "## Unreleased\n\n"):
            Path("CHANGELOG.md").write_text(f"# Changes\n\n{heading}## 1.5.0\n\n- New work.\n")
            self.head = os.environ["GITHUB_SHA"] = self.land()
            with self.subTest(heading=heading), self.assertRaisesRegex(ValueError, "requires new Unreleased"):
                release.plan("", workflow=True)
        self.assertEqual(list(self.tags), ["v1.4.0"])

    def test_validation_never_writes_even_on_main_or_a_tag(self):
        os.environ["RELEASE_ACTION"] = "validate"
        self.prepare()
        self.assertIn("rehearsal only", (release.DIST / "release-notes.md").read_text())
        for ref in ("refs/heads/main", "refs/heads/topic", "refs/tags/v1.4.0"):
            os.environ["GITHUB_REF"] = ref
            with self.assertRaisesRegex(ValueError, "validation cannot publish"):
                release.publish()
        self.assertFalse(self.writes)

    def test_wrong_origin_ref_version_event_or_checkout_cannot_publish(self):
        for env in (dict(GITHUB_REPOSITORY="other/trk"), dict(GITHUB_REF="refs/heads/topic"),
                    dict(GITHUB_REF="refs/tags/v0.1.0"), dict(GITHUB_REF="refs/heads/Main"),
                    dict(RELEASE_TAG="v0.1.1"), dict(GITHUB_EVENT_NAME="push"),
                    dict(GITHUB_SHA="0" * 40)):
            with self.subTest(env=env), patch.dict(os.environ, env), self.assertRaises(ValueError):
                release.plan("", workflow=True)
        self.assertFalse(self.writes)

    def test_manual_tag_keeps_its_identity_and_promoted_notes(self):
        tag = "v0.1.0"
        release.run("git", "tag", "-a", tag, "-m", "manual")
        self.tags[tag] = {"sha": release.run("git", "rev-parse", tag)}
        os.environ.update(GITHUB_EVENT_NAME="push", GITHUB_REF=f"refs/tags/{tag}",
                          GITHUB_EVENT_PATH="event")
        Path("event").write_text('{"deleted":true}')
        with self.assertRaisesRegex(ValueError, "deleted"):
            release.plan("", workflow=True)
        Path("event").write_text('{"deleted":false}')
        self.assemble()
        release.publish()
        self.assertTrue(self.releases[-1]["prerelease"])
        self.assertIn("Current release notes.", self.releases[-1]["body"])
        self.assertFalse(any(path.startswith("git/") for _, path in self.writes))

    def test_stale_tip_tag_and_release_collisions_never_overwrite(self):
        self.prepare()
        self.head = "b" * 40
        with self.assertRaisesRegex(ValueError, "stale main"):
            release.publish()
        self.head = os.environ["GITHUB_SHA"]
        self.tags["v1.4.0"] = {"sha": "c" * 40}
        with self.assertRaisesRegex(ValueError, "tag collision"):
            release.publish()
        for draft in (True, False):
            self.releases = [{"draft": draft, "tag_name": "v1.4.0"}]
            with self.assertRaisesRegex(ValueError, "already exists"):
                release.publish()
        self.assertFalse(self.writes)

    def test_concurrent_ref_creation_aborts_before_draft(self):
        self.prepare()
        with patch.object(release, "remote_tag", return_value=None):
            self.tags["v1.4.0"] = {"sha": "b" * 40}
            with self.assertRaisesRegex(ValueError, "ref already exists"):
                release.publish()
        self.assertEqual(self.tags["v1.4.0"]["sha"], "b" * 40)
        self.assertFalse(self.releases)

    def test_failed_verification_prevents_tag_creation(self):
        self.prepare()
        for name in ("CHANGELOG.md", "release-notes.md", "install-release.sh", "SHA256SUMS"):
            path = release.DIST / name
            original = path.read_bytes()
            path.write_bytes(original + b"changed")
            with self.subTest(name=name), self.assertRaises(ValueError):
                release.publish()
            path.write_bytes(original)
        self.assertFalse(self.writes)

    def test_interrupted_upload_only_original_run_can_recover(self):
        self.prepare()
        def interrupt(path, **kwargs):
            if kwargs.get("asset"):
                raise OSError("interrupted")
            return self.api(path, **kwargs)
        with patch.object(release, "api", interrupt), self.assertRaisesRegex(OSError, "interrupted"):
            release.publish()
        self.assertTrue(self.releases[-1]["draft"])
        with self.assertRaisesRegex(ValueError, "already exists"):
            release.publish()
        self.releases.clear()  # maintainer removed the incomplete draft, kept the tag
        os.environ["GITHUB_RUN_ATTEMPT"] = "2"
        with patch.dict(os.environ, GITHUB_RUN_ID="99"), self.assertRaisesRegex(ValueError, "collision"):
            release.publish()
        release.publish()
        self.assertFalse(self.releases[-1]["draft"])
        self.assertEqual(self.writes.count(("POST", "git/refs")), 1)

    def test_bad_remote_digest_leaves_draft_private(self):
        self.prepare()
        def corrupt(path, **kwargs):
            result = self.api(path, **kwargs)
            if kwargs.get("asset"):
                result["digest"] = "sha256:bad"
            return result
        with patch.object(release, "api", corrupt), self.assertRaisesRegex(ValueError, "draft assets"):
            release.publish()
        self.assertTrue(self.releases[-1]["draft"])


class ScopedContractTargets(unittest.TestCase):
    def test_release_and_runbook_test_targets_resolve(self):
        root = Path(__file__).resolve().parents[1]
        result = subprocess.run(
            ["cargo", "metadata", "--locked", "--offline", "--no-deps",
             "--format-version", "1"],
            cwd=root, check=True, capture_output=True, text=True,
        )
        targets = {
            package["name"]: {
                target["name"] for target in package["targets"]
                if "test" in target["kind"]
            }
            for package in json.loads(result.stdout)["packages"]
        }
        for path in [".github/workflows/release.yml", "docs/development.md"]:
            commands = [
                shlex.split(line.strip())
                for line in (root / path).read_text().splitlines()
                if line.strip().startswith("cargo test --locked -p ")
            ]
            self.assertTrue(commands, path)
            for command in commands:
                package = command[command.index("-p") + 1]
                for index, argument in enumerate(command):
                    if argument == "--test":
                        with self.subTest(path=path, package=package,
                                          target=command[index + 1]):
                            self.assertIn(command[index + 1], targets[package])


if __name__ == "__main__":
    unittest.main()
