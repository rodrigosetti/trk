#!/usr/bin/env python3
"""Exercise the project-to-user boundary and restore a disposable backup (Python 3.12+, Git, tar)."""

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def schema(database):
    # Let SQLite manage WAL sidecars, and close before copying or replacing state.
    with closing(sqlite3.connect(database)) as connection:
        return connection.execute("PRAGMA user_version").fetchone()[0]


def files(directory):
    return {str(path.relative_to(directory)): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in directory.rglob("*") if path.is_file()}


def exercise(previous, current):
    with tempfile.TemporaryDirectory(prefix="trk-upgrade-", dir=Path.cwd()) as temporary:
        root = Path(temporary).resolve()
        home = root / "home"
        home.mkdir()
        project = root / "project"
        project.mkdir()
        tools = root / "tools"
        tools.mkdir()
        for tool in ("git", "tar", "gzip"):
            (tools / tool).symlink_to(shutil.which(tool))
        env = dict(PATH=str(tools), TMPDIR=str(root), HOME=str(home),
                   XDG_CONFIG_HOME=str(home / ".config"),
                   GIT_CEILING_DIRECTORIES=str(root),
                   GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)

        def run(*args):
            return subprocess.run(args, cwd=project, env=env, text=True,
                                  capture_output=True, timeout=15, check=False)

        def checked(*args):
            result = run(*args)
            require(result.returncode == 0,
                    f"{args}: exit {result.returncode}\n{result.stdout}\n{result.stderr}")
            return result

        installed = home / ".local/bin/trk"
        installed.parent.mkdir(parents=True)

        def replace(binary):
            staged = installed.with_name("trk.next")
            shutil.copy2(binary, staged)
            staged.replace(installed)

        def cli(*args, binary=installed):
            result = checked(str(binary), "--json", "--as",
                             "human:release@example.invalid", *args)
            payload = json.loads(result.stdout)
            require(payload["ok"], f"{args}: {payload}")
            return payload["data"], result.stderr

        checked("git", "init", "--quiet")
        checked("git", "config", "user.name", "Upgrade Trial")
        checked("git", "config", "user.email", "release@example.invalid")
        checked("git", "-c", "core.hooksPath=/dev/null", "commit", "--quiet",
                "--allow-empty", "-m", "Fixture")
        replace(previous)
        previous_version = checked(str(installed), "--version").stdout.strip()
        # Only the previous binary accepts this flag; seed a real legacy issue ID.
        # Select the disposable home with the matching binary's selector only.
        state = project / ".trk"
        env["TRK_DIR"] = str(state)
        cli("install", "--prefix", "trial")
        config = state / "config.toml"
        original = config.read_text()
        require('interval = "5m"' in original, "fixture needs the queue interval setting")
        config.write_text(original.replace('interval = "5m"', 'interval = "17m"')
                          + "\n# Preserve this project's customized upgrade fixture.\n")
        custom = state / "upgrade-trial.txt"
        custom.write_text("Project-owned file, not an embedded default.\n")
        legacy_config = config.read_bytes()
        expected_custom = custom.read_bytes()
        old_schema = schema(state / "trk.db")
        require(old_schema > 0, "previous binary did not initialize a versioned tracker")
        require("schema = 2" in original, "previous binary must create config grammar 2")

        def create(title, issue_type):
            contract, _ = cli("fields", "--type", issue_type)
            args = ["create", title, "--type", issue_type, "--priority", "P1"]
            for field in contract["fields"]:
                args.extend(["--field", f"{field}=Preserve this supported upgrade fixture."])
            return cli(*args)

        created, _ = create("Preserve this issue", "change")
        issue_id = created["id"]
        require(issue_id.startswith("trial-"), "previous binary did not create a legacy ID")
        expected, _ = cli("show", issue_id)
        fields = ("id", "title", "description", "content", "state", "priority", "type", "created_by")

        def preserved(config_bytes):
            actual, _ = cli("show", issue_id)
            require({key: actual[key] for key in fields}
                    == {key: expected[key] for key in fields}, "issue changed")
            require(config.read_bytes() == config_bytes, "custom config changed")
            require(custom.read_bytes() == expected_custom, "custom project file changed")

        status, _ = cli("queue", "status")
        require(not status["enabled"] and status["runner"] is None
                and status["supervisor"] is None, "fixture queue is not stopped")
        backup = root / "before-upgrade.tar.gz"
        checked("tar", "-C", str(project), "-czf", str(backup), ".trk")
        retained = root / "trk-before-upgrade"
        shutil.copy2(installed, retained)
        print(f"Previous: {previous_version}; SQLite schema {old_schema}")
        before_switch = files(state)

        replace(current)
        current_version = checked(str(installed), "--version").stdout.strip()
        rejected = run(str(installed), "--json", "list")
        require(rejected.returncode != 0 and json.loads(rejected.stdout)["error"]["code"] == "bad_args",
                "obsolete selector silently redirected the command")
        del env["TRK_DIR"]
        env["TRK_HOME"] = str(state)
        refused = run(str(installed), "--json", "install")
        require(refused.returncode != 0 and json.loads(refused.stdout)["error"]["code"] == "config_invalid",
                "project database was adopted as a user installation")
        env["TRK_HOME"] = str(home / ".trk")
        cli("install")
        skill = home / ".agents/skills/trk/SKILL.md"
        skill_before = skill.read_bytes()
        require(cli("list")[0] == [], "project issues imported automatically")
        require(files(state) == before_switch,
                "installation modified project state")
        print(f"Current: {current_version}; PASS separate home, no automatic import")

        created, _ = create("Independent user issue", "research")
        require(created.get("repository") is None, "the previous checkout leaked into user filing")
        new_id = created["id"]
        require(len(new_id) == 5 and all(c in "0123456789abcdefghjkmnpqrstvwxyz" for c in new_id),
                f"current binary did not create a five-character ID: {new_id!r}")
        cli("install")
        require(cli("show", new_id)[0]["title"] == created["title"], "repeat lost user work")
        state.rename(project / ".trk.retained")
        checked("tar", "-C", str(project), "-xzf", str(backup))
        replace(retained)
        del env["TRK_HOME"]
        env["TRK_DIR"] = str(state)
        require(checked(str(installed), "--version").stdout.strip() == previous_version,
                "recovery did not restore the matching binary")
        require(schema(state / "trk.db") == old_schema, "recovery did not restore old schema")
        preserved(legacy_config)
        listed, _ = cli("list")
        require([row["id"] for row in listed] == [issue_id], "recovery kept post-backup data")
        print("PASS full-directory recovery with matching binary and pre-upgrade backup")

        before_removal = files(state)
        installed.unlink()  # The documented archive-channel uninstall.
        require(not installed.exists() and files(state) == before_removal,
                "binary removal changed project data")
        require(skill.read_bytes() == skill_before, "binary removal changed shared skill")
        replace(retained)
        preserved(legacy_config)
        print("PASS archive uninstall keeps tracker files and shared skill; reinstall opens the same issue")

        del env["TRK_DIR"]
        env["TRK_HOME"] = str(home / ".trk")
        replace(current)
        conflict, _ = cli("import", "plan", str(project), "--output", str(root / "inspection"))
        require(conflict["status"] == "inspection_only"
                and "queue" in conflict["sources"][0]["configuration"]["installation_conflicts"],
                "custom queue interval must stop an unreviewed import")
        # Keep the destination's policy. The 17-minute original is in the
        # offline archive; review again with the source reconciled to defaults.
        config.write_text(original)
        for write in (False, True):
            review = root / ("post-write" if write else "clean")
            plan = str(review / "plan.json")
            report, _ = cli("import", "plan", str(project), "--legacy-binary", str(retained),
                            "--output", str(review))
            require(report["status"] == "review", report["blockers"])
            token = report["sources"][0]["token"]
            for step in ("apply", "verify", "activate"):
                cli("import", step, plan)
            mapped = cli("import", "lookup", issue_id, "--source", token)[0]["id"]
            issue = cli("show", mapped)[0]
            require(issue["content"] == expected["content"]
                    and issue["repository"]["primary_root"] == str(project)
                    and cli("show", new_id)[0]["title"] == created["title"], issue)
            if not write:
                require(cli("import", "rollback", plan)[0]["status"] == "rolled_back",
                        "clean activation did not roll back")
                require(config.read_text() == original and schema(state / "trk.db") == old_schema,
                        "rollback did not restore the original project")
                continue
            cli("note", mapped, "Keep this post-cutover work")
            result = run(str(installed), "--json", "--as", "human:release@example.invalid",
                         "import", "rollback", plan)
            require(result.returncode != 0 and json.loads(result.stdout)["error"]["code"] == "invalid_state"
                    and (review / "post-write.sqlite").is_file(), "unsafe rollback after writes")
            cli("import", "keep", plan)
            require(cli("show", mapped, "--with", "notes")[0]["notes"][-1]["body"]
                    == "Keep this post-cutover work", "lost post-cutover write")
        print("PASS project import, lookup, clean rollback, post-write refusal, snapshot and keep")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", type=Path, required=True,
                        help="previous native project trk binary with prefixed IDs and schema-2 config")
    parser.add_argument("--current", type=Path, required=True, help="current native trk binary")
    args = parser.parse_args()
    exercise(args.previous.resolve(strict=True), args.current.resolve(strict=True))


if __name__ == "__main__":
    main()
