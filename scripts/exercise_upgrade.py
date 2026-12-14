#!/usr/bin/env python3
"""Exercise two real trk builds in a disposable project (Python 3.12+, Git, tar)."""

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
    with tempfile.TemporaryDirectory(prefix="trk-upgrade-") as temporary:
        root = Path(temporary).resolve()
        home = root / "home"
        home.mkdir()
        project = root / "project"
        project.mkdir()
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("TRK_", "GIT_", "XDG_", "HERDR_"))}
        env.update(HOME=str(home), XDG_CONFIG_HOME=str(home / ".config"),
                   XDG_DATA_HOME=str(home / ".local/share"), NO_COLOR="1",
                   TRK_DIR=str(project / ".trk"), GIT_CEILING_DIRECTORIES=str(root),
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
        cli("install", "--prefix", "trial")
        state = project / ".trk"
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
        require(old_schema == 30, "previous binary must create SQLite schema 30")
        require("schema = 2" in original, "previous binary must create config grammar 2")

        def create(title):
            contract, _ = cli("fields", "--type", "change")
            args = ["create", title, "--type", "change", "--priority", "P1"]
            for field in contract["fields"]:
                args.extend(["--field", f"{field}=Preserve this supported upgrade fixture."])
            return cli(*args)

        created, _ = create("Preserve this issue")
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

        cli("queue", "stop")
        status, _ = cli("queue", "status")
        require(not status["enabled"] and status["runner"] is None
                and status["supervisor"] is None, "fixture queue is not stopped")
        backup = root / "before-upgrade.tar.gz"
        checked("tar", "-C", str(project), "-czf", str(backup), ".trk")
        retained = root / "trk-before-upgrade"
        shutil.copy2(installed, retained)
        print(f"Previous: {previous_version}; SQLite schema {old_schema}")

        replace(current)
        current_version = checked(str(installed), "--version").stdout.strip()
        rejected = run(str(installed), "--json", "list")
        payload = json.loads(rejected.stdout)
        require(rejected.returncode != 0 and payload["error"]["code"] == "config_invalid",
                f"current binary did not reject the obsolete setting: {payload}")
        require(config.read_bytes() == legacy_config and schema(state / "trk.db") == old_schema,
                "opening with legacy configuration modified project state")

        # The current parser rejects the removed setting. Edit only the disposable
        # config after backing it up; the legacy issue ID itself is not translated.
        prefix_setting = b'\nprefix = "trial"\n'
        require(prefix_setting in legacy_config, "previous config did not set the legacy prefix")
        current_config = legacy_config.replace(prefix_setting, b"\n", 1)
        config.write_bytes(current_config)
        listed, _ = cli("list")
        require([(row["id"], row["title"]) for row in listed]
                == [(issue_id, expected["title"])], "opening rewrote the issue ID")
        require(schema(state / "trk.db") == old_schema, "opening changed the database schema")
        suffix = issue_id.removeprefix("trial-")
        rejected = run(str(installed), "--json", "show", suffix)
        require(rejected.returncode != 0 and json.loads(rejected.stdout)["error"]["code"] == "not_found",
                "current binary resolved a legacy suffix")
        cli("install")
        preserved(current_config)
        cli("list")  # A fresh process reopens the same database.
        preserved(current_config)
        print(f"Current: {current_version}; SQLite schema {old_schema}")
        print("PASS unchanged legacy ID on exact reads, reinstall and restart; no suffix alias")

        # Distinguish rollback from simply reopening the upgraded state.
        created, _ = create("Post-upgrade issue, absent from the backup")
        new_id = created["id"]
        require(len(new_id) == 5 and all(c in "0123456789abcdefghjkmnpqrstvwxyz" for c in new_id),
                f"current binary did not create a five-character ID: {new_id!r}")
        config.write_bytes(current_config.replace(b'interval = "17m"', b'interval = "19m"'))
        cli("queue", "stop")
        state.rename(project / ".trk.after-upgrade")
        checked("tar", "-C", str(project), "-xzf", str(backup))
        replace(retained)
        require(checked(str(installed), "--version").stdout.strip() == previous_version,
                "recovery did not restore the matching binary")
        require(schema(state / "trk.db") == old_schema, "recovery did not restore old schema")
        preserved(legacy_config)
        listed, _ = cli("list")
        require([row["id"] for row in listed] == [issue_id], "recovery kept post-backup data")
        print("PASS full-directory recovery with matching binary and pre-upgrade backup")

        before_removal = files(state)
        skill = project / ".agents/skills/trk/SKILL.md"
        skill_before = skill.read_bytes()
        installed.unlink()  # The documented archive-channel uninstall.
        require(not installed.exists() and files(state) == before_removal,
                "binary removal changed project data")
        require(skill.read_bytes() == skill_before, "binary removal changed project skill")
        replace(retained)
        preserved(legacy_config)
        print("PASS archive uninstall keeps all project files; reinstall opens the same issue")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", type=Path, required=True,
                        help="previous native trk binary with prefixed IDs and SQLite schema 30")
    parser.add_argument("--current", type=Path, required=True, help="current native trk binary")
    args = parser.parse_args()
    exercise(args.previous.resolve(strict=True), args.current.resolve(strict=True))


if __name__ == "__main__":
    main()
