#!/usr/bin/env python3
"""Two native release archives; stdlib only. Run from the checkout root."""

import argparse
from collections import Counter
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
from urllib.parse import quote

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
REPO = "rodrigosetti/trk"
VERSION = r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?"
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


def workspace_version():
    with open("Cargo.toml", "rb") as manifest:
        version = tomllib.load(manifest)["workspace"]["package"]["version"]
    require(re.fullmatch(VERSION, version), "invalid Cargo version")
    return version


def pending_entries(text):
    sections = re.findall(r"^## Unreleased[ \t]*\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    require(len(sections) <= 1, "duplicate Unreleased section")
    if not sections:
        return []
    return [entry.strip() for entry in re.split(r"(?=^- )", sections[0], flags=re.M)
            if entry.strip()]


def new_entries(previous, current):
    # Match complete bullets (including continuations), not lines or positions.
    remaining = Counter(previous)
    added = []
    for entry in current:
        if remaining[entry]:
            remaining[entry] -= 1
        else:
            added.append(entry)
    require(not any(remaining.values()), "published Unreleased entries changed or disappeared")
    return "\n".join(added)


def release_sections(published, text):
    # Only published snapshots form boundaries. An interrupted tag is not a release.
    by_commit = {}
    for tag in published:
        commit = run("git", "rev-parse", f"refs/tags/{tag}^{{commit}}")
        require(commit not in by_commit, "multiple release versions on one commit")
        by_commit[commit] = tag
    previous = []
    history = []
    if by_commit:
        for commit in run("git", "rev-list", "--reverse", "--topo-order", "HEAD").splitlines():
            if commit not in by_commit:
                continue
            tag = by_commit.pop(commit)
            snapshot = run("git", "show", f"{commit}:CHANGELOG.md")
            entries = pending_entries(snapshot)
            retained = version_section(text, tag[1:])
            if entries:
                body = new_entries(previous, entries)
                if not retained:
                    history.append(f"## {tag[1:]}\n\n{body}\n\n")
            else:
                # Manual promotion resets the accumulation window, not history.
                original = version_section(snapshot, tag[1:])
                require(original and original[1].strip(), f"{tag} lacks published notes")
                body = original[1].strip()
            if retained or not entries:
                require(retained and retained[1].strip() == body,
                        f"published section {tag} changed or disappeared")
            previous = entries
        require(not by_commit, "candidate does not descend from all published releases")
    return previous, "".join(reversed(history))


def version_section(text, version):
    matches = re.finditer(rf"^## {re.escape(version)}(?:[ \t][^\n]*)?\n(.*?)(?=^## |\Z)",
                          text, re.M | re.S)
    section = next(matches, None)
    require(next(matches, None) is None, f"duplicate section for {version}")
    return section


def prepare_changelog(version, mode, published):
    text = Path("CHANGELOG.md").read_text()
    previous, history = release_sections(published, text)
    entries = pending_entries(text)
    section = version_section(text, version)
    if entries:
        require(mode != "tag", "promote Unreleased notes and select a new version before tagging")
        require(mode != "publish" or not section, "version already in changelog")
        changes = new_entries(previous, entries)
        if mode == "validate" and not changes:
            changes = "No new Unreleased entries."
        require(changes, "no new Unreleased entries to publish")
        history = f"## {version}\n\n{changes}\n\n" + history
        text = re.sub(r"^## Unreleased[ \t]*\n.*?(?=^## |\Z)",
                      lambda _: "## Unreleased\n\n" + history, text, flags=re.M | re.S)
    else:
        require(mode != "publish", "automatic publication requires new Unreleased entries")
        require(section and section[1].strip(), f"CHANGELOG.md has no section for {version}")
        changes = section[1].strip()
        text = text[:section.end()] + "\n\n" + history + text[section.end():]
    return changes, text.rstrip() + "\n", mode == "validate" and bool(entries)


def candidate(tag, mode, published):
    version = workspace_version()
    expected = f"v{version}"
    require(not tag or tag == expected,
            f"tag {tag!r} does not match Cargo version {expected!r}")
    commit = run("git", "rev-parse", "HEAD")
    short = run("git", "rev-parse", "--short=10", "HEAD")
    changes, changelog, rehearsal = prepare_changelog(version, mode, published)
    data = {"version": version, "tag": expected, "commit": commit, "short": short}
    floors = "\n".join(
        f"| `{target}` | {info['os_floor']} | {info['libc_floor'] or 'system libc'} |"
        for target, info in TARGETS.items()
    )
    install_version = "VERSION" if rehearsal else version
    notes = (
        f"# trk {version}\n\nCommit: `{commit}`\n\n"
        + ("**Unreleased rehearsal only. Do not install a previous release with this version.**\n\n"
           if rehearsal else "")
        + changes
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
    return data, {"CHANGELOG.md": changelog, "release-notes.md": notes}


def api(path, *, method="GET", body=None, paginate=False, asset=None):
    url = f"repos/{REPO}/{path}"
    args = ["gh", "api", "--method", method]
    if paginate:
        args.extend(["--paginate", "--slurp"])
    if asset:
        url = "https://uploads.github.com/" + url
        args.extend(["--input", str(asset), "-H", "Content-Type: application/octet-stream"])
    if body is not None:
        args.extend(["--input", "-"])
    return json.loads(run(*args, url, input=json.dumps(body) if body is not None else None))


def workflow_candidate():
    event = os.environ["GITHUB_EVENT_NAME"]
    ref = os.environ["GITHUB_REF"]
    tag = os.environ.get("RELEASE_TAG", "")
    if event == "workflow_dispatch":
        mode = os.environ["RELEASE_ACTION"]
        require(mode in ("validate", "publish"), "choose validate or publish")
        require(mode != "publish" or ref == "refs/heads/main", "publish requires main")
        if ref.startswith("refs/tags/"):
            require(not tag or ref == f"refs/tags/{tag}", "unexpected validation tag")
            tag = ref.removeprefix("refs/tags/")
    else:
        require(event == "push" and ref.startswith("refs/tags/v"), "not a release event")
        require(not json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())["deleted"],
                "deleted tag")
        mode, tag = "tag", ref.removeprefix("refs/tags/")
    commit = run("git", "rev-parse", "HEAD")
    require(commit == os.environ["GITHUB_SHA"], "checkout differs from event SHA")
    expected = "v" + workspace_version()
    if mode != "validate":
        require(os.environ["GITHUB_REPOSITORY"] == REPO, "unexpected release repository")
        subprocess.run(["git", "merge-base", "--is-ancestor", commit, "refs/remotes/origin/main"],
                       check=True)
    if mode == "tag":
        require(tag == expected and run("git", "cat-file", "-t", f"refs/tags/{tag}") == "tag"
                and run("git", "rev-parse", f"refs/tags/{tag}^{{commit}}") == commit,
                "expected matching annotated tag on candidate")
    published = set()
    for page in api("releases?per_page=100", paginate=True):
        for item in page:
            name = item["tag_name"]
            require(mode == "validate" or name != expected, "release or draft already exists")
            if not item["draft"] and re.fullmatch("v" + VERSION, name):
                published.add(name)
    if mode == "validate":
        published.intersection_update(run("git", "tag", "--merged", "HEAD").splitlines())
        published.discard(expected)
    return mode, candidate(tag, mode, published)


def plan(tag, workflow=False):
    if workflow:
        mode, (data, files) = workflow_candidate()
    else:
        mode = "tag" if tag else "validate"
        data, files = candidate(tag, mode, [])
    DIST.mkdir(exist_ok=True)
    (DIST / "plan.json").write_text(json.dumps(data, indent=2) + "\n")
    for name, text in files.items():
        (DIST / name).write_text(text)
    if workflow:
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            output.write(f"commit={data['commit']}\npublish={str(mode != 'validate').lower()}\n")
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
    verify_checkout(data)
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


def verify_checkout(data):
    require(run("git", "rev-parse", "HEAD") == data["commit"]
            and data["version"] == workspace_version() and data["tag"] == "v" + data["version"],
            "checkout changed since plan")


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def asset_digests(data):
    expected = {archive_name(data, target) for target in TARGETS}
    require({path.name for path in DIST.glob("*.tar.gz")} == expected,
            "release requires exactly both supported archives")
    checksums = {}
    for target in TARGETS:
        name = archive_name(data, target)
        with tarfile.open(DIST / name) as package:
            member = f"{name.removesuffix('.tar.gz')}/RELEASE.json"
            with package.extractfile(member) as manifest:
                require(json.load(manifest) == metadata(data, target),
                        f"{name}: release metadata does not match plan")
        checksums[name] = digest(DIST / name)
    checksums["install-release.sh"] = digest(Path(__file__).with_name("install-release.sh"))
    checksums["CHANGELOG.md"] = digest(DIST / "CHANGELOG.md")
    return checksums


def sum_file(checksums):
    return "".join(f"{checksums[name]}  {name}\n" for name in sorted(checksums))


def assemble():
    data = read_plan()
    verify_checkout(data)
    checksums = asset_digests(data)
    shutil.copy2(Path(__file__).with_name("install-release.sh"), DIST / "install-release.sh")
    (DIST / "SHA256SUMS").write_text(sum_file(checksums))
    print("Assembled both smoke-tested archives and SHA256SUMS")


def remote_tag(tag):
    refs = api(f"git/matching-refs/tags/{tag}")
    for ref in refs:
        if ref["ref"] == f"refs/tags/{tag}":
            require(ref["object"]["type"] == "tag", "not an annotated tag")
            return ref["object"]["sha"]
    return None


def bind_tag(mode, data):
    tag, commit = data["tag"], data["commit"]
    oid = remote_tag(tag)
    if mode == "tag":
        require(oid == run("git", "rev-parse", f"refs/tags/{tag}"), "manual tag changed")
        return oid

    message = f"trk {data['version']}\n\nRelease run: {os.environ['GITHUB_RUN_ID']}"
    if oid:
        # Only the original run may finish after an interrupted publication.
        obj = api(f"git/tags/{oid}")
        require(int(os.environ["GITHUB_RUN_ATTEMPT"]) > 1 and obj["tag"] == tag
                and obj["object"]["type"] == "commit" and obj["object"]["sha"] == commit
                and obj["message"].rstrip() == message, "tag collision")
        return oid
    require(api("git/ref/heads/main")["object"]["sha"] == commit, "stale main dispatch")
    obj = api("git/tags", method="POST", body={
        "tag": tag, "message": message, "object": commit, "type": "commit",
    })
    # Create only. Even a concurrent insertion of the same target must fail.
    api("git/refs", method="POST", body={"ref": f"refs/tags/{tag}", "sha": obj["sha"]})
    require(remote_tag(tag) == obj["sha"], "new tag changed")
    return obj["sha"]


def publish():
    mode, (data, files) = workflow_candidate()
    require(mode in ("publish", "tag"), "validation cannot publish")
    require(read_plan() == data, "candidate differs from plan")
    for name, text in files.items():
        require((DIST / name).read_bytes() == text.encode(), f"{name} differs from plan")
    checksums = asset_digests(data)
    require(digest(DIST / "install-release.sh") == checksums["install-release.sh"]
            and (DIST / "SHA256SUMS").read_bytes() == sum_file(checksums).encode(),
            "assembled checksums do not match")
    checksums["SHA256SUMS"] = digest(DIST / "SHA256SUMS")
    tag = data["tag"]
    oid = bind_tag(mode, data)
    draft = {
        "tag_name": tag, "target_commitish": data["commit"], "name": f"trk {data['version']}",
        "draft": True, "prerelease": tag.startswith("v0.") or "-" in tag,
        "body": files["release-notes.md"],
    }
    created = api("releases", method="POST", body=draft)
    require(created["draft"] and created["tag_name"] == tag, "unexpected draft")
    path = f"releases/{created['id']}"
    for name in checksums:
        api(f"{path}/assets?name={quote(name)}", method="POST", asset=DIST / name)
    # Never edit by tag: a different draft or release may exist by now.
    current = api(path)
    require(all(current[key] == draft[key] for key in ("tag_name", "name", "draft", "prerelease", "body")),
            "draft changed during upload")
    assets = current["assets"]
    require(len(assets) == len(checksums) and all(a["state"] == "uploaded" for a in assets)
            and {a["name"]: a["digest"] for a in assets}
            == {name: f"sha256:{value}" for name, value in checksums.items()},
            "draft assets do not match verified files")
    require(remote_tag(tag) == oid, "tag changed before publication")
    result = api(path, method="PATCH", body={"draft": False})
    require(not result["draft"] and result["tag_name"] == tag, "publication not confirmed")
    print(result["html_url"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    options = commands.add_parser("plan").add_mutually_exclusive_group()
    options.add_argument("--tag", default="")
    options.add_argument("--workflow", action="store_true")
    commands.add_parser("publish")
    commands.add_parser("build").add_argument("--target", choices=TARGETS, required=True)
    commands.add_parser("assemble")
    commands.add_parser("smoke").add_argument("archive", type=Path)
    args = parser.parse_args()
    if args.command == "plan":
        plan(args.tag, args.workflow)
    elif args.command == "publish":
        publish()
    elif args.command == "build":
        build(args.target)
    elif args.command == "smoke":
        smoke(args.archive, read_plan())
    else:
        assemble()


if __name__ == "__main__":
    main()
