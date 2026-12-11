#!/usr/bin/env python3
"""Explicit schema-25 -> 28 migration; never modifies or activates the source.

Run from a complete source checkout with Python 3.12+ (SQLite with FTS5/JSON).
See docs/install-upgrade.md for the required offline cutover and restore procedure.
"""

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
LEGACY = """coalesce(json_extract(snapshot, '$.kind') NOT IN ('manual', 'gated'), 1)
            OR json_type(snapshot, '$.legacy_record') IS NOT NULL"""
OWNERSHIP = {
    "claims": "SELECT count(*) FROM claim WHERE released_at IS NULL",
    "runs": "SELECT count(*) FROM run WHERE ended_at IS NULL",
    "recoverable_sessions": "SELECT count(*) FROM run_session WHERE revoked = 0 AND pid IS NOT NULL",
    "worker_attempts": "SELECT count(*) FROM worker_attempt WHERE phase <> 'ended'",
    "queue_locks": "SELECT count(*) FROM check_lock",
    "queue_watchers": "SELECT count(*) FROM check_watch",
    "queue_supervisors": "SELECT count(*) FROM queue_supervisor WHERE supervisor IS NOT NULL",
    "enabled_queue": "SELECT count(*) FROM queue_setting WHERE enabled = 1",
    "enabled_workers": "SELECT count(*) FROM worker_setting WHERE enabled = 1",
}
ARCHIVE_SQL = """
CREATE TABLE schema25_accepted_wait (
  wait_id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issue(id),
  revision INTEGER NOT NULL,
  original_claim INTEGER REFERENCES claim(id),
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot)),
  UNIQUE(issue_id, revision)
);
INSERT INTO schema25_accepted_wait SELECT * FROM accepted_wait;
CREATE TABLE schema25_legacy_wait_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES schema25_accepted_wait(wait_id),
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot))
);
INSERT INTO schema25_legacy_wait_result SELECT * FROM legacy_wait_result;
CREATE TABLE schema25_gate_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES schema25_accepted_wait(wait_id),
  attempt_id TEXT NOT NULL UNIQUE,
  finished_at TEXT NOT NULL,
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot))
);
INSERT INTO schema25_gate_result SELECT * FROM gate_result;
CREATE TABLE schema25_issue_wait (
  id TEXT PRIMARY KEY REFERENCES issue(id),
  waiting_check TEXT,
  last_check_exit INTEGER
);
INSERT INTO schema25_issue_wait SELECT id, waiting_check, last_check_exit FROM issue;
CREATE TABLE schema25_object (
  type TEXT NOT NULL, name TEXT PRIMARY KEY, tbl_name TEXT NOT NULL, sql TEXT
);
INSERT INTO schema25_object SELECT type, name, tbl_name, sql FROM original.sqlite_schema;
"""


class MigrationError(ValueError):
    pass


def quote(name):
    return '"' + name.replace('"', '""') + '"'


def execute_sql(conn, sql):
    """Unlike executescript, never implicitly commit our migration transaction."""
    statement = ""
    for line in sql.splitlines(keepends=True):
        statement += line
        if sqlite3.complete_statement(statement):
            conn.execute(statement)
            statement = ""
    if statement.strip():
        # A trailing comment is valid; an incomplete SQL statement is an error.
        conn.execute(statement)


def check_integrity(conn):
    if conn.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
        raise MigrationError("SQLite integrity_check failed")
    failures = conn.execute("PRAGMA foreign_key_check").fetchall()
    if failures:
        raise MigrationError(f"SQLite foreign_key_check failed: {failures}")
    for (view,) in conn.execute("SELECT name FROM sqlite_schema WHERE type='view'"):
        conn.execute(f"SELECT * FROM {quote(view)} LIMIT 0")


def columns(conn, table, schema="main"):
    return [row[1] for row in conn.execute(
        f"PRAGMA {schema}.table_xinfo({quote(table)})") if row[6] == 0]


def sql_tokens(sql):
    """Ignore DDL formatting/comments, never string contents or token boundaries."""
    if sql is None:
        return None
    tokens = re.findall(
        r"""--[^\n]*|/\*.*?\*/|'(?:''|[^'])*'|"(?:\"\"|[^"])*"|`(?:``|[^`])*`|\[[^\]]*\]|\w+|\s+|.""",
        sql, re.DOTALL,
    )
    return tuple(token for token in tokens
                 if not token.isspace() and not token.startswith(("--", "/*")))


def admit_shape(conn):
    """Check the historical identity, not just a user_version label.

    Column order differs between historical ALTER chains and consolidated schemas.
    Extra unrelated tables survive. Unknown changes to rebuilt objects refuse.
    """
    if conn.execute("PRAGMA user_version").fetchone()[0] != 25:
        raise MigrationError("source must be historical SQLite schema 25; no reset or downgrade")
    with closing(sqlite3.connect(":memory:")) as expected:
        expected.executescript((ROOT / "scripts/fixtures/schema_v25.sql").read_text())
        for (table,) in expected.execute("SELECT name FROM sqlite_schema WHERE type='table'"):
            def shape(database):
                return sorted(row[1:] for row in database.execute(
                    f"PRAGMA table_xinfo({quote(table)})"))
            if shape(conn) != shape(expected):
                raise MigrationError(f"unsupported schema-25 table shape: {table}")
        objects = "SELECT type,name,tbl_name,sql FROM sqlite_schema WHERE tbl_name IN ('issue','legacy_wait_result')"
        def definitions(database):
            return {(kind, name, table, sql_tokens(sql))
                    for kind, name, table, sql in database.execute(objects)}
        if definitions(conn) != definitions(expected):
            raise MigrationError("unsupported objects on rebuilt schema-25 tables")
    if conn.execute("SELECT 1 FROM sqlite_schema WHERE name GLOB 'schema25_*'").fetchone():
        raise MigrationError("source already contains a schema25 migration archive")
    check_integrity(conn)


def admission(conn, validation):
    ownership = {name: count for name, sql in OWNERSHIP.items()
                 if (count := conn.execute(sql).fetchone()[0])}
    pending_legacy = conn.execute(f"""
        SELECT i.id FROM issue i WHERE i.state='waiting' AND
          (i.waiting_check IS NOT NULL OR EXISTS (
            SELECT 1 FROM accepted_wait w WHERE w.issue_id=i.id AND ({LEGACY})
              AND w.revision=(SELECT max(revision) FROM accepted_wait WHERE issue_id=i.id)))
        ORDER BY i.id
    """).fetchall()
    if pending_legacy:
        raise MigrationError(f"pending unsupported waits: {pending_legacy}; resolve with the original CLI, never reinterpret")
    pending_gates = [row[0] for row in conn.execute("""
        SELECT i.id FROM issue i JOIN accepted_wait w ON w.issue_id=i.id
        WHERE i.state='waiting' AND json_extract(w.snapshot,'$.kind')='gated'
          AND w.revision=(SELECT max(revision) FROM accepted_wait WHERE issue_id=i.id)
        ORDER BY i.id
    """)]
    if not validation and (ownership or pending_gates):
        raise MigrationError(f"offline migration refused: ownership={ownership}, pending_gates={pending_gates}; "
                             "finish sessions and gates; human must stop queue/workers/observers; never clear ownership")
    return ownership, pending_gates


def compare_rows(conn, table, source_table=None, names=None, predicate=""):
    """Compare typed SQL multisets, including duplicate rows, without JSON conversion."""
    source_table = source_table or table
    names = names or columns(conn, source_table, "original")
    selected = ",".join(map(quote, names))
    old = f"SELECT {selected},count(*) FROM original.{quote(source_table)} {predicate} GROUP BY {selected}"
    new = f"SELECT {selected},count(*) FROM main.{quote(table)} GROUP BY {selected}"
    for left, right in ((old, new), (new, old)):
        if conn.execute(f"SELECT 1 FROM ({left} EXCEPT {right}) LIMIT 1").fetchone():
            raise MigrationError(f"preservation check failed: {source_table} -> {table}")


def verify_preservation(conn):
    for (table,) in conn.execute("SELECT name FROM original.sqlite_schema WHERE type='table'"):
        if table == "legacy_wait_result":
            compare_rows(conn, "schema25_legacy_wait_result", table)
        elif table == "issue":
            names = [name for name in columns(conn, table, "original")
                     if name not in ("waiting_check", "last_check_exit")]
            compare_rows(conn, table, names=names)
            compare_rows(conn, "schema25_issue_wait", table,
                         ["id", "waiting_check", "last_check_exit"])
            if conn.execute("SELECT 1 FROM issue WHERE tags <> '[]'").fetchone():
                raise MigrationError("migration unexpectedly manufactured tags")
        elif table == "accepted_wait":
            compare_rows(conn, "schema25_accepted_wait", table)
            compare_rows(conn, table, predicate=f"WHERE NOT ({LEGACY})")
        elif table == "gate_result":
            compare_rows(conn, "schema25_gate_result", table)
            compare_rows(conn, table, predicate=f"WHERE wait_id NOT IN (SELECT wait_id FROM original.accepted_wait WHERE {LEGACY})")
        else:
            compare_rows(conn, table)


def seal(conn, validation):
    # Never put payload text in a trigger or execute a historical definition.
    # SQLite forbids triggers on FTS virtual/shadow tables. They are derived search
    # indexes, not execution authority; every operational base table is sealed.
    tables = conn.execute("""SELECT name FROM pragma_table_list
        WHERE schema='main' AND type='table' AND name NOT GLOB 'sqlite_*'""").fetchall()
    for (table,) in tables:
        if validation or table.startswith("schema25_"):
            message = ("schema25 validation copy is read-only; never activate" if validation
                       else "schema25 migration history is immutable")
            for action in ("INSERT", "UPDATE", "DELETE"):
                trigger = quote(f"schema25_seal_{table}_{action.lower()}")
                conn.execute(f"CREATE TRIGGER {trigger} BEFORE {action} ON {quote(table)} "
                             f"BEGIN SELECT RAISE(ABORT, '{message}'); END")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sync_file(path):
    with path.open("rb") as stream:
        os.fsync(stream.fileno())


def migrate(source, output, *, validation=False):
    source = Path(source).resolve(strict=True)
    output = Path(output).absolute()
    # Reserve the destination without replacing any file, symlink or partial run.
    output.mkdir(mode=0o700)
    backup = output / "backup-v25.db"
    database = output / "trk.db"
    deadline = time.monotonic() + 30

    def progress(status, remaining, total):
        if time.monotonic() > deadline:
            raise MigrationError("snapshot timed out; source unchanged; retry to a new destination")

    with closing(sqlite3.connect(source.as_uri() + "?mode=ro", uri=True, timeout=5)) as src:
        with closing(sqlite3.connect(backup)) as dst:
            src.backup(dst, pages=256, progress=progress)
            dst.execute("PRAGMA journal_mode=DELETE")
    sync_file(backup)
    shutil.copyfile(backup, database)
    with closing(sqlite3.connect(database, uri=True, isolation_level=None)) as conn:
        # Archive/rebuild references inside one transaction; validate before commit.
        conn.execute("PRAGMA foreign_keys=OFF")
        conn.execute("PRAGMA synchronous=FULL")
        conn.execute("ATTACH DATABASE ? AS original", (backup.as_uri() + "?mode=ro",))
        conn.execute("BEGIN IMMEDIATE")
        try:
            admit_shape(conn)
            ownership, pending_gates = admission(conn, validation)
            removed = conn.execute(f"SELECT count(*) FROM accepted_wait WHERE {LEGACY}").fetchone()[0]
            execute_sql(conn, ARCHIVE_SQL)
            conn.execute(f"DELETE FROM gate_result WHERE wait_id IN (SELECT wait_id FROM accepted_wait WHERE {LEGACY})")
            conn.execute(f"DELETE FROM accepted_wait WHERE {LEGACY}")
            # Historical version 26 adds tags; version 27 rebuilds issue and removes
            # legacy runtime storage; version 28 avoids redundant FTS rewrites.
            conn.execute("""ALTER TABLE issue ADD COLUMN tags TEXT NOT NULL DEFAULT '[]'
                CHECK (json_valid(tags) AND json_type(tags) = 'array')""")
            for version in (27, 28):
                execute_sql(conn, (ROOT / f"crates/trk-core/src/migration_v{version}.sql").read_text())
            verify_preservation(conn)
            seal(conn, validation)
            check_integrity(conn)
            conn.execute("PRAGMA user_version=28")
            report = {
                "source": str(source), "source_version": 25, "target_version": 28,
                "mode": "validation" if validation else "offline",
                "ownership": ownership, "pending_gates": pending_gates,
                "removed_unsupported_waits": removed,
                "archived": {name: conn.execute(f"SELECT count(*) FROM {name}").fetchone()[0]
                             for name in ("schema25_accepted_wait", "schema25_legacy_wait_result",
                                          "schema25_gate_result", "schema25_issue_wait")},
                "backup_sha256": digest(backup),
                "activation": "never activate this validation copy" if validation else
                              "operator must keep source offline and follow documented backup/cutover procedure",
            }
            conn.commit()
        except BaseException:
            conn.rollback()
            raise
    sync_file(database)
    report["database_sha256"] = digest(database)
    # The completion receipt is last. Interrupted outputs are never resumed or
    # promoted: retain their backup and rerun from the source into a fresh directory.
    receipt = output / "report.json.pending"
    with receipt.open("x") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    receipt.rename(output / "report.json")
    fd = os.open(output, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="existing historical schema-25 database (never modified)")
    parser.add_argument("output", type=Path, help="new output directory; existing destinations are refused")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--validation-copy", action="store_true", help="write-sealed observer copy; cannot be activated")
    mode.add_argument("--offline", action="store_true", help="operator confirms all source writers/observers stopped; check durable ownership")
    args = parser.parse_args()
    try:
        report = migrate(args.source, args.output, validation=args.validation_copy)
    except (OSError, sqlite3.Error, MigrationError) as error:
        print(f"migration refused or interrupted: {error}; source unchanged; retain backup and use a fresh output directory", file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
