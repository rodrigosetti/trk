"""Offline installer acceptance cases using real release tar/hash/rename operations."""

import hashlib
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest

import release

INSTALLER = Path(__file__).with_name("install-release.sh").resolve()
SKILL_PATHS = ["SKILL.md", "references/installation.md", "references/tracking.md"]


class InstallerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(dir=Path.cwd())
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.home = self.root / "home with 'quotes"
        self.home.mkdir()
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.assets = self.root / "assets"
        self.assets.mkdir()
        clean = {key: value for key, value in os.environ.items()
                 if not key.startswith(("TRK_", "GIT_", "XDG_"))}
        self.env = {**clean, "HOME": str(self.home),
                    "PATH": f"{self.tools}:{os.environ['PATH']}",
                    "ASSETS": str(self.assets), "SYSTEM": "Darwin", "MACHINE": "arm64",
                    "OS_VERSION": "15.0", "LIBC": "glibc 2.35"}
        self.tool("uname", 'case "$1" in -s) echo "$SYSTEM";; -m) echo "$MACHINE";; esac')
        self.tool("sw_vers", 'echo "$OS_VERSION"')
        self.tool("getconf", 'echo "$LIBC"')
        self.tool("curl", '''
while [ "$#" -gt 0 ]; do
    case "$1" in
        https://*) url=$1; shift ;;
        -o) output=$2; shift 2 ;;
        --proto|--proto-redir) shift 2 ;;
        *) shift ;;
    esac
done
relative=${url#https://github.com/rodrigosetti/trk/releases/download/}
[ "$relative" != "$url" ] || exit 1
cp "$ASSETS/$relative" "$output"
''')

    def tool(self, name, body):
        path = self.tools / name
        path.write_text("#!/bin/sh\nset -eu\n" + body + "\n")
        path.chmod(0o755)

    @property
    def binary(self):
        return self.home / ".local/bin/trk"

    @staticmethod
    def skill_contents(version, target):
        return {path: f"# {version} {target}: {path}\n".encode() for path in SKILL_PATHS}

    @property
    def skill(self):
        return self.binary.parent / ".trk-package/skill"

    def assert_skill(self, path, version, target="aarch64-apple-darwin"):
        self.assertEqual({str(file.relative_to(path)): file.read_bytes()
                          for file in path.rglob("*.md")}, self.skill_contents(version, target))

    def fixture(self, version="0.1.0", target="aarch64-apple-darwin", *, omit=None,
                extra_inventory="", extra_members=()):
        directory = self.assets / f"v{version}"
        directory.mkdir(exist_ok=True)
        name = release.archive_name({"version": version}, target)
        binary = (f'#!/bin/sh\n: > "$HOME/trk-executed"\nexit 99\n'
                  f"# {version} {target}\n").encode()
        root = name.removesuffix(".tar.gz")
        inventory = "".join(f"skill/{path}\n" for path in SKILL_PATHS) + extra_inventory
        members = {"trk": binary, "SKILLFILES": inventory.encode()}
        members.update({f"skill/{path}": content
                        for path, content in self.skill_contents(version, target).items()
                        if path != omit})
        entries = [(f"{root}/{path}", data) for path, data in members.items()]
        entries.extend(extra_members)
        with tarfile.open(directory / name, "w:gz") as package:
            for path, content in entries:
                member = tarfile.TarInfo(path)
                member.size = len(content)
                package.addfile(member, io.BytesIO(content))
        digest = hashlib.sha256((directory / name).read_bytes()).hexdigest()
        (directory / "SHA256SUMS").write_text(f"{digest}  {name}\n")
        return binary, directory / name

    def run_installer(self, *args, success=True):
        result = subprocess.run(["sh", str(INSTALLER), *args], env=self.env,
                                cwd=self.home, text=True, capture_output=True)
        if success:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertFalse(list(self.home.rglob(".trk-install.*")))
        self.assertFalse((self.home / "trk-executed").exists())
        return result

    def test_first_install_pinned_reinstall_and_update_both_targets(self):
        for target, info in release.TARGETS.items():
            with self.subTest(target=target):
                self.env.update(SYSTEM=info["system"], MACHINE=info["machine"])
                external = self.home / ".agents/skills/trk"
                pinned = self.root / "pinned" / target
                old, _ = self.fixture(target=target)
                output = self.run_installer("--version", "v0.1.0").stdout
                self.assertEqual(self.binary.read_bytes(), old)
                self.assertFalse(self.binary.is_symlink())
                self.assertTrue(self.skill.is_symlink())
                self.assertFalse((self.home / ".agents").exists())
                external.parent.mkdir(parents=True)
                external.symlink_to(self.skill, target_is_directory=True)
                external_inode = external.lstat().st_ino
                self.assert_skill(external, "0.1.0", target)
                self.assertTrue(os.access(self.binary, os.X_OK))
                self.assertIn(str(self.binary), output)
                self.assertIn('export PATH=', output)
                self.assertIn('rm -f ', output)
                self.assertIn('less install-release.sh', output)
                # Execute the emitted PATH guidance, including embedded quotes.
                guidance = next(line.split(": ", 1)[1] for line in output.splitlines()
                                if line.startswith("PATH ("))
                path = subprocess.check_output(["sh", "-c", guidance + '; printf %s "$PATH"'],
                                               env=self.env, text=True)
                self.assertEqual(path.split(":")[0], str(self.binary.parent))
                self.run_installer("--version", "0.1.0")
                self.assert_skill(external, "0.1.0", target)
                self.assertEqual(len(list(self.skill.parent.glob("skill.*"))), 1)
                self.run_installer("--version", "0.1.0", "--bin-dir", str(pinned))
                pinned_skill = pinned / ".trk-package/skill"
                self.assert_skill(pinned_skill, "0.1.0", target)
                self.assertEqual(self.binary.read_bytes(), old)
                new, _ = self.fixture("0.2.0", target)
                self.run_installer("--version", "0.2.0")
                self.assertEqual(self.binary.read_bytes(), new)
                self.assertEqual(external.lstat().st_ino, external_inode)
                self.assertEqual(external.readlink(), self.skill)
                self.assert_skill(external, "0.2.0", target)
                self.assertEqual((pinned / "trk").read_bytes(), old)
                self.assert_skill(pinned_skill, "0.1.0", target)
                output = self.run_installer("--version", "0.2.0").stdout
                self.assert_skill(external, "0.2.0", target)
                self.assertEqual(len(list(self.skill.parent.glob("skill.*"))), 1)
                self.assertEqual(sorted(p.name for p in self.home.iterdir()), [".agents", ".local"])
                removal = next(line.split(": ", 1)[1] for line in output.splitlines()
                               if line.startswith("Remove release:"))
                subprocess.run(["sh", "-c", removal], check=True, env=self.env)
                self.assertFalse(self.binary.exists())
                self.assertFalse(self.skill.is_symlink())
                self.assertFalse(self.skill.parent.exists())
                self.assertTrue(external.is_symlink())
                self.assertFalse(external.exists())
                self.assert_skill(pinned_skill, "0.1.0", target)
                external.unlink()
                external.parent.rmdir()
                (self.home / ".agents").rmdir()

    def test_failed_checksum_keeps_previous_binary_and_mode(self):
        old, archive = self.fixture()
        self.run_installer("--version", "0.1.0")
        before = self.binary.stat()
        previous = self.skill.readlink()
        archive.write_bytes(b"corrupted archive")
        result = self.run_installer("--version", "0.1.0", success=False)
        self.assertIn("checksum mismatch", result.stderr)
        self.assertEqual(self.binary.read_bytes(), old)
        self.assertEqual(self.binary.stat().st_ino, before.st_ino)
        self.assertEqual(self.binary.stat().st_mode, before.st_mode)
        self.assertEqual(self.skill.readlink(), previous)
        self.assert_skill(self.skill, "0.1.0")

    def test_unsupported_target_and_platform_floors_write_nothing(self):
        for system, machine, os_version, libc in [
            ("Linux", "aarch64", "15", "glibc 2.35"),
            ("Darwin", "x86_64", "15", "glibc 2.35"),
            ("Darwin", "arm64", "14.9", "glibc 2.35"),
            ("Linux", "x86_64", "15", "glibc 2.34"),
            ("Linux", "x86_64", "15", "musl"),
        ]:
            with self.subTest(system=system, machine=machine, libc=libc, os=os_version):
                self.env.update(SYSTEM=system, MACHINE=machine, OS_VERSION=os_version, LIBC=libc)
                self.run_installer("--version", "0.1.0", success=False)
                self.assertEqual(list(self.home.iterdir()), [])

    def test_failed_download_and_invalid_verified_archive_keep_previous_binary(self):
        old, _ = self.fixture()
        self.run_installer("--version", "0.1.0")
        previous = self.skill.readlink()
        self.run_installer("--version", "0.2.0", success=False)
        self.assertEqual(self.binary.read_bytes(), old)
        self.assertEqual(self.skill.readlink(), previous)
        self.assert_skill(self.skill, "0.1.0")
        _, archive = self.fixture("0.2.0")
        archive.write_bytes(b"not a tar archive")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        (archive.parent / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n")
        self.run_installer("--version", "0.2.0", success=False)
        self.assertEqual(self.binary.read_bytes(), old)
        self.assertEqual(self.skill.readlink(), previous)
        self.assert_skill(self.skill, "0.1.0")

    def test_verified_archive_with_incomplete_or_unsafe_inventory_keeps_previous_install(self):
        old, _ = self.fixture()
        self.run_installer("--version", "0.1.0")
        previous = self.skill.readlink()
        for omit, bad_line in [("SKILL.md", ""), ("references/tracking.md", ""),
                               (None, "skill/references/../../escaped.md\n"),
                               (None, "skill/references/tracking.md\n")]:
            with self.subTest(omit=omit, bad_line=bad_line):
                self.fixture("0.2.0", omit=omit, extra_inventory=bad_line)
                self.run_installer("--version", "0.2.0", success=False)
                self.assertEqual(self.binary.read_bytes(), old)
                self.assertEqual(self.skill.readlink(), previous)
                self.assert_skill(self.skill, "0.1.0")
                self.assertEqual(len(list(self.skill.parent.glob("skill.*"))), 1)

    def test_archive_never_writes_unselected_members_to_disk(self):
        sentinel = self.home / "sentinel"
        sentinel.write_bytes(b"untouched")
        archive_members = [(str(sentinel), b"overwrite"), ("../sentinel", b"overwrite")]
        self.fixture("0.1.0", extra_members=archive_members)
        self.run_installer("--version", "0.1.0")
        self.assertEqual(sentinel.read_bytes(), b"untouched")
        self.assert_skill(self.skill, "0.1.0")

    def test_refuses_unmanaged_package_pointer_without_modifying_it(self):
        external = self.home / "custom skill"
        external.mkdir()
        document = external / "SKILL.md"
        document.write_bytes(b"custom skill")
        self.skill.parent.mkdir(parents=True)
        self.skill.symlink_to(external, target_is_directory=True)
        self.fixture()
        self.run_installer("--version", "0.1.0", success=False)
        self.assertEqual(self.skill.readlink(), external)
        self.assertEqual(document.read_bytes(), b"custom skill")
        self.assertFalse(self.binary.exists())

    def test_missing_duplicate_or_invalid_checksum_keeps_previous_binary(self):
        old, archive = self.fixture()
        self.run_installer("--version", "0.1.0")
        sums = archive.parent / "SHA256SUMS"
        valid = sums.read_text()
        for content in ["", valid * 2, f"{'z' * 64}  {archive.name}\n"]:
            with self.subTest(content=content):
                sums.write_text(content)
                self.run_installer("--version", "0.1.0", success=False)
                self.assertEqual(self.binary.read_bytes(), old)

    def test_missing_version_and_unsafe_arguments_write_nothing(self):
        for args in [[], ["--version", "../bad"], ["--version"],
                     ["--version", "0.1.0", "--bin-dir", "relative"]]:
            with self.subTest(args=args):
                self.run_installer(*args, success=False)
                self.assertEqual(list(self.home.iterdir()), [])

    def test_custom_destination_and_directory_refusal(self):
        expected, _ = self.fixture()
        destination = self.home / "custom bin"
        self.run_installer("--version", "0.1.0", "--bin-dir", str(destination))
        self.assertEqual((destination / "trk").read_bytes(), expected)
        (destination / "trk").unlink()
        (destination / "trk").mkdir()
        self.run_installer("--version", "0.1.0", "--bin-dir", str(destination), success=False)
        self.assertTrue((destination / "trk").is_dir())


if __name__ == "__main__":
    unittest.main()
