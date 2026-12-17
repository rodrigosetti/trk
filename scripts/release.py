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
import sys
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
RUNBOOK = Path("docs/install-upgrade.md")
API = (
    Path("crates/trk-cli/src/server/openapi.json"),
    Path("web/client.mjs"),
    Path("web/client.d.mts"),
    Path("web/routes.mjs"),
)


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
    pending = re.search(r"^## Unreleased\n(.*?)(?=^## |\Z)", changelog, re.M | re.S)
    rehearsal = bool(pending and pending[1].strip())
    if rehearsal:
        require(not tag, "promote Unreleased notes and select a new version before tagging")
        section = pending
    require(section, f"CHANGELOG.md has no section for {version}")
    data = {"version": version, "tag": expected, "commit": commit, "short": short}
    DIST.mkdir(exist_ok=True)
    (DIST / "plan.json").write_text(json.dumps(data, indent=2) + "\n")
    floors = "\n".join(
        f"| `{target}` | {info['os_floor']} | {info['libc_floor'] or 'system libc'} |"
        for target, info in TARGETS.items()
    )
    install_version = "VERSION" if rehearsal else version
    (DIST / "release-notes.md").write_text(
        f"# trk {version}\n\nCommit: `{commit}`\n\n"
        + ("**Unreleased rehearsal only. Do not install a previous release with this version.**\n\n"
           if rehearsal else "")
        + section[1].strip()
        + "\n\n## Prebuilt archives\n\n"
        "Both native packaged trials are required before publication.\n\n"
        "| Target | Supported OS floor | libc floor |\n| --- | --- | --- |\n"
        + floors
        + "\n\nGit is required for checkout work. Git, Rust, Node.js, an agent harness, "
        "and Herdr are not required for tracker-only use.\n\n"
        "Use the release's `install-release.sh --version " + install_version + "` for a verified "
        "per-user binary and skill install, or verify your archive against `SHA256SUMS` before "
        "extracting it manually. For a new tracker, run `trk install` once from any directory. "
        "Keep older project trackers and binaries intact for separate offline migration. "
        "Finish active sessions and follow `install-upgrade.md` inside the archive "
        "([online copy](https://rodrigosetti.github.io/trk/install-upgrade.html#server-cutover)) "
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


def checkout_quick_start(cli, repo, other):
    fields = cli("fields", "--repo", ".", "--type", "change", cwd=repo)
    require(fields["fields"] == ["scope", "acceptance_criteria"], fields)
    leases = cli("create", "Add claim leases", "--repo", ".", "--type", "change", "-p", "P1",
                 "--field", "scope=Expire crashed agents' claims.",
                 "--field", "acceptance_criteria=Expired claims become available; live claims stay owned.",
                 cwd=repo)
    rollout = cli("create", "Enable leases in production", "--repo", ".", "--type", "change",
                  "--blocked-by", leases["id"], "--field", "scope=Enable claim leases in production.",
                  "--field", "acceptance_criteria=Production uses the verified lease policy.", cwd=repo)
    ready = cli("ready", "--repo", ".", cwd=repo)
    require([issue["id"] for issue in ready] == [leases["id"]], ready)
    require(cli("show", leases["id"], cwd=other)["title"] == leases["title"], leases)
    listed = {issue["id"] for issue in cli("list", cwd=other)}
    require({leases["id"], rollout["id"]} <= listed, "missing checkout work in global list")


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
        require((package_root / RUNBOOK.name).read_bytes() == RUNBOOK.read_bytes(),
                "packaged offline recovery instructions differ from source")
        for source in API:
            packaged = package_root / "api" / source.name
            require(not packaged.is_symlink() and packaged.read_bytes() == source.read_bytes(),
                    f"packaged client differs from source at {source.name}")
        home = root / "home"
        home.mkdir()
        # Do not inherit a coordinating session, launcher endpoints or discovery
        # tools. Prove standalone tracking first, before adding Git or a package.
        tools = root / "tools"
        tools.mkdir()
        env = dict(HOME=str(home), TRK_HOME=str(home / ".trk"), TMPDIR=str(root),
                   PATH=str(tools), NO_COLOR="1", GIT_CEILING_DIRECTORIES=str(root),
                   GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   TRK_ACTOR="agent:release:smoke")
        repo = root / "trial"
        repo.mkdir()
        actual = run(str(binary), "--version", cwd=repo, env=env)
        expected = f"trk {data['version']} ({data['short']})"
        require(actual == expected, f"expected {expected!r}, got {actual!r}")

        def cli(*args, cwd=home):
            result = json.loads(run(str(binary), "--json", *args, cwd=cwd, env=env))
            require(result["ok"], f"trk {args} failed: {result}")
            return result["data"]

        installed = cli("install")
        require(installed["db_created"], "install did not create a database")
        herdr = home / ".config/herdr-app"
        require(not herdr.exists(), "fresh install created Herdr resources")
        shared_skill = home / ".agents/skills/trk"
        require(not shared_skill.is_symlink() and cli("whoami")["skill"] == "current",
                "standalone binary did not materialize its embedded skill")
        verify_skill_tree(shared_skill)
        fields = cli("fields")
        require(fields["type"] == "research" and fields["fields"] == ["question", "scope"], fields)
        research = cli("create", "Check the filing form", "-p", "P1",
                       "--field", "question=What do I need to file independent research?",
                       "--field", "scope=Inspect the default fields in this installation.")
        ident = research["id"]
        require(research["repository"] is None and cli("ready")[0]["id"] == ident, research)
        require(cli("list", "repo=none")[0]["id"] == ident, research)
        require(not cli("server", "status")["running"], "cold requests started a listener")
        cli("server", "start")
        try:
            run(shutil.which("node"), str(Path("scripts/packaged_client.mjs").resolve()),
                str(package_root / "api/client.mjs"), ident, env=env, cwd=home)
            notes = cli("show", ident, "--with", "notes")["notes"]
            require(len(notes) == 1 and notes[0]["body"] == "Packaged client trial", notes)
        finally:
            cli("server", "stop")
        cli("claim", ident)
        cli("note", ident, "The research form requires question and scope, in that order.")
        cli("close", ident, "-m", "Checked the default form with trk fields.")
        require(any(event["op"] == "note" for event in cli("log", ident)), "missing filing note")

        package_dir = package_root / ".trk-package"
        package_dir.mkdir()
        packaged_skill = package_dir / "skill"
        packaged_skill.symlink_to("../skill", target_is_directory=True)
        # A previous panel may contain personal edits. Upgrading the CLI
        # must neither refresh it nor clean up the user's layout or bindings.
        for path in ("mods/trk/main.js", "mods/trk-tabs/main.js", "mods/trk-spaces/main.js",
                     "layouts/trk.json", "keys.json"):
            (herdr / path).parent.mkdir(parents=True, exist_ok=True)
            (herdr / path).write_text(f"personal edits: {path}")

        def panel_files():
            return {p.relative_to(herdr): p.read_bytes() for p in herdr.rglob("*") if p.is_file()}

        previous = panel_files()
        require(not cli("install")["db_created"], "reinstall replaced the tracker")
        require(shared_skill.is_symlink() and os.readlink(shared_skill) == str(packaged_skill),
                "user skill not linked to the stable packaged skill path")
        verify_skill_tree(shared_skill)
        require((home / ".trk/trk.db").is_file(), "missing per-user database")
        (tools / "git").symlink_to(shutil.which("git"))
        web = root / "web"
        for checkout in (repo, web):
            run("git", "init", "--quiet", "-b", "main", str(checkout), env=env)
            run("git", "-C", str(checkout), "config", "user.name", "Release Trial", env=env)
            run("git", "-C", str(checkout), "config", "user.email", "release@example.invalid", env=env)
            run("git", "-C", str(checkout), "commit", "--quiet", "--allow-empty", "-m", "Trial", env=env)
            issue = cli("create", "Compare embedded databases", "--type", "research",
                        "--field", "question=Which database meets our latency target?",
                        "--field", "scope=Compare SQLite and DuckDB on small local datasets.",
                        cwd=checkout)
            require(issue["repository"] is None, issue)
            require(set(checkout.iterdir()) == {checkout / ".git"}, "filing modified the checkout")
        independent = cli("list", "repo=none")
        require(len(independent) == 3 and cli("show", ident, cwd=web)["state"] == "closed",
                "independent issues did not share one installation")
        require(cli("fields", "--repo", ".", "--verbose", cwd=repo)["type"] == "change",
                "checkout default is not change")
        change = cli("create", "Batch writes", "--repo", ".", "--type", "change",
                     "--field", "scope=Group writes in one transaction.",
                     "--field", "acceptance_criteria=One failure rolls back the entire batch.", cwd=repo)
        cli("dep", "add", issue["id"], "--blocks", change["id"], cwd=web)
        require(cli("list", "--repo", ".", cwd=repo)[0]["id"] == change["id"]
                and not cli("ready", "--repo", ".", cwd=repo), "filter lost external blocker")
        require(cli("show", change["id"], cwd=web)["repository"]["primary_root"] == str(repo),
                "show selected the caller's checkout")
        checkout_quick_start(cli, web, repo)
        snapshot = cli("dashboard", cwd=repo)
        polled = cli("dashboard", "--wait-change", snapshot["etag"], "--timeout", "0s", cwd=repo)
        require(snapshot["issues"] == polled["issues"] and snapshot["etag"] == polled["etag"],
                "unchanged dashboard long poll disagrees with snapshot")
        require(panel_files() == previous, "upgrade modified existing Herdr resources")
        require(not (repo / ".trk").exists() and not (web / ".trk").exists(),
                "checkout acquired tracker files")
        exercise_bundle(binary, root, env, Path.cwd().resolve())
        subprocess.run(["node", "web/packaged-smoke.mjs", binary, root / "browser", sys.executable],
                       check=True, timeout=120)
        print(f"PASS {archive.name}: {actual}; embedded/package skills, no-tool tracking, two checkouts")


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
        shutil.copy2(RUNBOOK, stage / RUNBOOK.name)
        (stage / "api").mkdir()
        for source in API:
            shutil.copy2(source, stage / "api")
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
