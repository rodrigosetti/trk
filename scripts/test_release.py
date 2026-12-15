"""Release guard edge cases; no compiler, network, or publication."""

from contextlib import chdir
import hashlib
import io
import json
from pathlib import Path
import subprocess
import shlex
import tarfile
import tempfile
import unittest

import release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(self.temporary.cleanup)
        self.cwd = chdir(self.temporary.name)
        self.cwd.__enter__()
        self.addCleanup(self.cwd.__exit__, None, None, None)
        Path("Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n')
        Path("CHANGELOG.md").write_text(
            "# Changelog\n\n## 0.1.0 — release pending\n\nCurrent release notes.\n"
            "\n## 0.0.1 — old\n\nOld notes must not leak.\n"
        )
        subprocess.run(["git", "init", "--quiet"], check=True)
        subprocess.run(["git", "-c", "user.name=Release Test", "-c",
                        "user.email=release@example.invalid", "-c", "core.hooksPath=/dev/null",
                        "commit", "--quiet", "--allow-empty", "-m", "fixture"], check=True)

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
        self.make_archives()
        data = release.read_plan()
        data["commit"] = "0" * 40
        (release.DIST / "plan.json").write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "metadata does not match"):
            release.assemble()
        self.assertFalse((release.DIST / "SHA256SUMS").exists())

    def test_checksums_cover_both_exact_archive_bytes(self):
        release.plan("")
        self.make_archives()
        release.assemble()
        rows = (release.DIST / "SHA256SUMS").read_text().splitlines()
        self.assertEqual({row.split("  ")[1] for row in rows},
                         {path.name for path in release.DIST.glob("*.tar.gz")} | {"install-release.sh"})
        for row in rows:
            digest, name = row.split("  ")
            self.assertEqual(digest, hashlib.sha256((release.DIST / name).read_bytes()).hexdigest())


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
