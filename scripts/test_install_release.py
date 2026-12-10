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
        self.env = {**os.environ, "HOME": str(self.home),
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

    def fixture(self, version="0.1.0", target="aarch64-apple-darwin"):
        directory = self.assets / f"v{version}"
        directory.mkdir(exist_ok=True)
        name = release.archive_name({"version": version}, target)
        binary = f"#!/bin/sh\necho 'installer must not execute trk' >&2\nexit 99\n# {version} {target}\n".encode()
        with tarfile.open(directory / name, "w:gz") as package:
            member = tarfile.TarInfo(name.removesuffix(".tar.gz") + "/trk")
            member.size = len(binary)
            package.addfile(member, io.BytesIO(binary))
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
        return result

    def test_first_install_pinned_reinstall_and_update_both_targets(self):
        for target, info in release.TARGETS.items():
            with self.subTest(target=target):
                self.env.update(SYSTEM=info["system"], MACHINE=info["machine"])
                self.binary.unlink(missing_ok=True)
                old, _ = self.fixture(target=target)
                output = self.run_installer("--version", "v0.1.0").stdout
                self.assertEqual(self.binary.read_bytes(), old)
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
                self.assertEqual(self.binary.read_bytes(), old)
                new, _ = self.fixture("0.2.0", target)
                self.run_installer("--version", "0.2.0")
                self.assertEqual(self.binary.read_bytes(), new)
                self.assertEqual(sorted(p.name for p in self.home.iterdir()), [".local"])
                removal = next(line.split(": ", 1)[1] for line in output.splitlines()
                               if line.startswith("Remove binary:"))
                subprocess.run(["sh", "-c", removal], check=True, env=self.env)
                self.assertFalse(self.binary.exists())

    def test_failed_checksum_keeps_previous_binary_and_mode(self):
        old, archive = self.fixture()
        self.run_installer("--version", "0.1.0")
        before = self.binary.stat()
        archive.write_bytes(b"corrupted archive")
        result = self.run_installer("--version", "0.1.0", success=False)
        self.assertIn("checksum mismatch", result.stderr)
        self.assertEqual(self.binary.read_bytes(), old)
        self.assertEqual(self.binary.stat().st_ino, before.st_ino)
        self.assertEqual(self.binary.stat().st_mode, before.st_mode)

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
        self.run_installer("--version", "0.2.0", success=False)
        self.assertEqual(self.binary.read_bytes(), old)
        _, archive = self.fixture("0.2.0")
        archive.write_bytes(b"not a tar archive")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        (archive.parent / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n")
        self.run_installer("--version", "0.2.0", success=False)
        self.assertEqual(self.binary.read_bytes(), old)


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
