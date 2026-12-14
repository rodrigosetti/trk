#!/usr/bin/env python3
"""Two native release archives; stdlib only. Run from the checkout root."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

from packaged_bundle import exercise as exercise_bundle


TARGETS = {
    "aarch64-apple-darwin": {
        "system": "Darwin", "machine": "arm64", "os_floor": "macOS 15",
        "libc_floor": None,
    },
    "x86_64-unknown-linux-gnu": {
        "system": "Linux", "machine": "x86_64", "os_floor": "Ubuntu 22.04",
        "libc_floor": "glibc 2.35",
    },
}
DIST = Path("dist")
SKILL = Path("skills/trk")


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def plan(tag):
    with open("Cargo.toml", "rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    expected = f"v{version}"
    require(not tag or tag == expected,
            f"tag {tag!r} does not match Cargo version {expected!r}")
    commit = run("git", "rev-parse", "HEAD")
    short = run("git", "rev-parse", "--short=10", "HEAD")
    changelog = Path("CHANGELOG.md").read_text()
    section = re.search(rf"^## {re.escape(version)}(?:[ —-][^\n]*)?\n(.*?)(?=^## |\Z)",
                        changelog, re.M | re.S)
    require(section, f"CHANGELOG.md has no section for {version}")
    data = {"version": version, "tag": expected, "commit": commit, "short": short}
    DIST.mkdir(exist_ok=True)
    (DIST / "plan.json").write_text(json.dumps(data, indent=2) + "\n")
    floors = "\n".join(
        f"| `{target}` | {info['os_floor']} | {info['libc_floor'] or 'system libc'} |"
        for target, info in TARGETS.items()
    )
    (DIST / "release-notes.md").write_text(
        f"# trk {version}\n\nCommit: `{commit}`\n\n"
        + section[1].strip()
        + "\n\n## Prebuilt archives\n\n"
        "Native packaged install/create/list tests passed for both targets before publication.\n\n"
        "| Target | Supported OS floor | libc floor |\n| --- | --- | --- |\n"
        + floors
        + "\n\nGit is required for the scratch-repo trial. Rust, Node.js, an agent harness, "
        "and Herdr are not required for tracker-only use.\n\n"
        "Use the release's `install-release.sh --version " + version + "` for a verified "
        "per-user binary and skill install, or verify your archive against `SHA256SUMS` before "
        "extracting it manually. For a new tracker, run `trk install` once from any directory. "
        "Keep older project trackers and binaries intact for separate offline migration. "
        "Finish active sessions and follow the [upgrade procedure](https://rodrigosetti.github.io/trk/install-upgrade.html) "
        "before upgrading. Source contributors can continue to use `./install.sh`.\n"
    )
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            for key, value in data.items():
                output.write(f"{key}={value}\n")
    print(json.dumps(data))


def archive_name(data, target):
    return f"trk-{data['version']}-{target}.tar.gz"


def metadata(data, target):
    return {**data, "target": target, **TARGETS[target]}


def read_plan():
    return json.loads((DIST / "plan.json").read_text())


def skill_inventory():
    return "skill/SKILL.md\n" + "".join(
        f"skill/references/{path.name}\n" for path in sorted((SKILL / "references").glob("*.md"))
    )


def verify_skill_tree(packaged):
    expected = {path.relative_to(SKILL): path for path in SKILL.rglob("*")}
    actual = {path.relative_to(packaged): path for path in packaged.rglob("*")}
    require(expected.keys() == actual.keys(), "packaged skill is incomplete or has extra entries")
    for name, source in expected.items():
        path = actual[name]
        require(not path.is_symlink()
                and (path.is_dir() if source.is_dir()
                     else path.is_file() and path.read_bytes() == source.read_bytes()),
                f"packaged skill differs from source at {name}")


def smoke(archive, data):
    # Never run the checkout binary or read project/user configuration.
    with tempfile.TemporaryDirectory(prefix="trk-release-", dir=DIST.resolve()) as temporary:
        root = Path(temporary)
        unpacked = root / "unpacked"
        with tarfile.open(archive) as package:
            package.extractall(unpacked, filter="data")
        package_root = unpacked / archive.name.removesuffix(".tar.gz")
        binary = package_root / "trk"
        require(binary.is_file() and not binary.is_symlink(), "archive must contain a regular trk binary")
        skill = package_root / "skill"
        require(not skill.is_symlink() and (package_root / "SKILLFILES").read_text() == skill_inventory(),
                "archive has an invalid skill inventory")
        verify_skill_tree(skill)
        package_dir = package_root / ".trk-package"
        package_dir.mkdir()
        packaged_skill = package_dir / "skill"
        packaged_skill.symlink_to("../skill", target_is_directory=True)
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("TRK_", "GIT_", "XDG_"))}
        home = root / "home"
        home.mkdir()
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
                   XDG_DATA_HOME=str(home / ".local/share"), NO_COLOR="1",
                   GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   TRK_ACTOR="agent:release:smoke")
        repo = root / "trial"
        repo.mkdir()
        run("git", "init", "--quiet", str(repo), env=env)
        actual = run(str(binary), "--version", cwd=repo, env=env)
        expected = f"trk {data['version']} ({data['short']})"
        run("git", "-C", str(repo), "config", "user.name", "Release Trial", env=env)
        run("git", "-C", str(repo), "config", "user.email", "release@example.invalid", env=env)
        run("git", "-C", str(repo), "commit", "--quiet", "--allow-empty", "-m", "Trial", env=env)
        require(actual == expected, f"expected {expected!r}, got {actual!r}")

        def cli(*args):
            result = json.loads(run(str(binary), "--json", *args, cwd=repo, env=env))
            require(result["ok"], f"trk {args} failed: {result}")
            return result["data"]

        installed = cli("install")
        require(installed["db_created"], "install did not create a database")
        shared_skill = home / ".agents/skills/trk"
        require(shared_skill.is_symlink() and os.readlink(shared_skill) == str(packaged_skill),
                "user skill not linked to the stable packaged skill path")
        verify_skill_tree(shared_skill)
        require((home / ".trk/trk.db").is_file(), "missing per-user database")
        require(set(repo.iterdir()) == {repo / ".git"}, "install modified the checkout")
        title = "Packaged release trial"
        created = cli("create", title, "--repo", ".", "--field", "scope=Packaged release trial",
                      "--field", "acceptance_criteria=Issue appears in list")
        listed = cli("list")
        require([(row["id"], row["title"]) for row in listed]
                == [(created["id"], title)], "created issue not returned by list")
        exercise_bundle(binary, root, env, Path.cwd().resolve())
        print(f"PASS {archive.name}: {actual}; scratch install/skill link/create/list")


def build(target):
    info = TARGETS[target]
    require((platform.system(), platform.machine()) == (info["system"], info["machine"]),
            f"{target} must build and smoke on its native runner")
    data = read_plan()
    require(run("git", "rev-parse", "HEAD") == data["commit"], "checkout changed since plan")
    env = dict(os.environ)
    if info["system"] == "Darwin":
        env["MACOSX_DEPLOYMENT_TARGET"] = "15.0"
    subprocess.run(["cargo", "build", "--release", "--locked", "--package", "trk-cli",
                    "--bin", "trk", "--target", target], env=env, check=True)
    name = archive_name(data, target)
    archive = DIST / name
    with tempfile.TemporaryDirectory(prefix="trk-package-", dir=DIST.resolve()) as temporary:
        stage = Path(temporary) / name.removesuffix(".tar.gz")
        stage.mkdir()
        shutil.copy2(Path("target") / target / "release/trk", stage / "trk")
        shutil.copy2("LICENSE", stage / "LICENSE")
        shutil.copytree(SKILL, stage / "skill")
        (stage / "SKILLFILES").write_text(skill_inventory())
        (stage / "RELEASE.json").write_text(json.dumps(metadata(data, target), indent=2) + "\n")
        with tarfile.open(archive, "w:gz") as package:
            package.add(stage, arcname=stage.name)
    smoke(archive, data)


def assemble():
    data = read_plan()
    expected = {archive_name(data, target) for target in TARGETS}
    require({path.name for path in DIST.glob("*.tar.gz")} == expected,
            "release requires exactly both supported archives")
    checksums = []
    for target in TARGETS:
        name = archive_name(data, target)
        with tarfile.open(DIST / name) as package:
            member = f"{name.removesuffix('.tar.gz')}/RELEASE.json"
            with package.extractfile(member) as manifest:
                require(json.load(manifest) == metadata(data, target),
                        f"{name}: release metadata does not match plan")
        with (DIST / name).open("rb") as archive:
            digest = hashlib.file_digest(archive, "sha256").hexdigest()
        checksums.append(f"{digest}  {name}\n")
    installer = DIST / "install-release.sh"
    shutil.copy2(Path(__file__).with_name("install-release.sh"), installer)
    checksums.append(f"{hashlib.sha256(installer.read_bytes()).hexdigest()}  {installer.name}\n")
    (DIST / "SHA256SUMS").write_text("".join(sorted(checksums)))
    print("Assembled both smoke-tested archives and SHA256SUMS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("plan").add_argument("--tag", default="")
    commands.add_parser("build").add_argument("--target", choices=TARGETS, required=True)
    commands.add_parser("assemble")
    commands.add_parser("smoke").add_argument("archive", type=Path)
    args = parser.parse_args()
    if args.command == "plan":
        plan(args.tag)
    elif args.command == "build":
        build(args.target)
    elif args.command == "smoke":
        smoke(args.archive, read_plan())
    else:
        assemble()


if __name__ == "__main__":
    main()
