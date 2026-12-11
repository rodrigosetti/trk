"""Offline schema-25 migration regressions; all databases are isolated fixtures.

schema_v25.sql is the original first 25 migrations extracted from git, not the
v26 baseline with a different user_version. Run with:
    python3 -m unittest discover -s scripts -p test_migrate_schema25.py
"""

import hashlib
import importlib.util
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/migrate_schema25.py"
FIXTURE = Path(__file__).with_name("fixtures") / "schema_v25.sql"
NOW = "2026-12-01T12:00:00Z"
HUMAN = "human:fixture@example.org"
AGENT = "agent:codex:fixture"


def connect(path):
    conn = sqlite3.connect(path)
    conn.execute("PRAGMA foreign_keys = ON")
    return conn


def quoted(name):
    return '"' + name.replace('"', '""') + '"'


def rows(conn, table):
    return sorted(conn.execute(f"SELECT * FROM {quoted(table)}").fetchall(), key=repr)


def database_snapshot(path):
    with sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True) as conn:
        schema = conn.execute(
            "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY type, name"
        ).fetchall()
        data = {
            name: rows(conn, name)
            for kind, name, _, _ in schema
            if kind == "table"
        }
        return conn.execute("PRAGMA user_version").fetchone()[0], schema, data


class Schema25MigrationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_file_location("schema25_migration_under_test", SCRIPT)
        cls.migration = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = cls.migration
        spec.loader.exec_module(cls.migration)

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="trk-schema25-test-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.source = self.root / "source.db"
        self.output = self.root / "converted"
        self.marker = self.root / "PAYLOAD_MUST_NOT_EXECUTE"
        self.db = connect(self.source)
        self.addCleanup(self.db.close)
        self.db.executescript(FIXTURE.read_text())
        self.db.execute("INSERT INTO harness VALUES ('codex')")
        self.db.execute(
            "INSERT INTO actor(id,kind,first_seen,meta) VALUES (?, 'human', ?, ?)",
            (HUMAN, NOW, ' { "display" : "Zoë 雪" } '),
        )
        self.db.execute(
            "INSERT INTO actor(id,kind,harness,on_behalf_of,first_seen) "
            "VALUES (?, 'agent', 'codex', ?, ?)", (AGENT, HUMAN, NOW),
        )
        self.db.execute(
            "INSERT INTO epic(name,description,created_by,created_at) VALUES ('migration',?,?,?)",
            ("Keep café / 雪", HUMAN, NOW),
        )
        self.issue("old", state="closed")
        self.issue("manual", state="waiting")
        self.issue("other")
        self.db.execute(
            "INSERT INTO claim(id,issue_id,actor,claimed_at,released_at,release_reason,"
            "worktree,host,agent,terminal,launcher) VALUES (11,'old',?,?,?,'closed',?,?,?,?,?)",
            (AGENT, NOW, NOW, "/tmp/worktree 雪", "fixture-host", "fixture-agent", "term-1", "rex"),
        )
        self.db.execute(
            "INSERT INTO run(id,issue_id,actor,harness,worktree,branch,authority_generation,"
            "current_claim,phase,created_at,ended_at,outcome) "
            "VALUES ('run-old','old',?,'codex','/tmp/worktree 雪','topic',3,11,'ended',?,?,'done')",
            (AGENT, NOW, NOW),
        )
        self.db.execute("UPDATE claim SET run_id='run-old',authority_generation=3 WHERE id=11")
        self.db.execute("INSERT INTO dep VALUES ('old','other',?,?)", (HUMAN, NOW))
        self.db.execute(
            "INSERT INTO link VALUES ('old','https://example.org/雪','Evidence',?,?)", (AGENT, NOW)
        )
        self.db.execute(
            "INSERT INTO event(seq,issue_id,actor,at,op,payload) VALUES (31,'old',?,?,'note',?)",
            (AGENT, NOW, ' { "body": "verbatim note café 雪", "amends": null } '),
        )
        self.db.execute(
            "INSERT INTO event(seq,issue_id,actor,at,op,payload) VALUES (32,'old',?,?,'wait',?)",
            (AGENT, NOW, '{ "original" : "legacy wait accepted" }'),
        )
        self.db.execute(
            "INSERT INTO wait_delivery VALUES (32,11,?,'delivered',?)",
            (' { "kind" : "restored", "run_id": "run-old" } ', "exact delivery 雪\n"),
        )
        self.db.execute(
            "INSERT INTO check_run(issue_id,result,at,duration_ms,exit,timed_out,output,"
            "output_truncated,wake) VALUES ('old','passed',?,7,0,0,?,0,?)",
            (NOW, "  original stdout 雪\n", ' { "kind" : "legacy", "exit": 0 } '),
        )
        self.db.execute(
            "INSERT INTO worker_setting(name,enabled,set_by,set_at,last_failure,last_dispatch) "
            "VALUES ('retired',0,?,?,?,?)",
            (HUMAN, NOW, ' { "reason": "past failure" } ', '{ "run": "run-old" }'),
        )
        self.db.execute(
            "INSERT INTO worker_attempt VALUES ('worker-old','retired','old',?,11,'ended',12345,?,?,?)",
            (AGENT, "fixture-host", NOW, "run-old"),
        )
        self.db.execute("INSERT INTO run_session VALUES ('run-old',12345,'birth','fixture-host',1)")
        self.db.execute(
            "INSERT INTO run_inbox(message_id,run_id,generation,instance_id,source,actor,text,state,"
            "created_at,acknowledged_at,settled_at,reason) "
            "VALUES ('message-old','run-old',3,'instance-1','human',?,?,'completed',?,?,?,?)",
            (HUMAN, "  original message 雪\n", NOW, NOW, NOW, "acknowledged"),
        )
        self.accept("old-manual", "old", 1, "manual")
        self.accept("old-gated", "old", 2, "gated")
        self.accept("old-legacy", "old", 3, "legacy_shell")
        self.accept("manual-older-legacy", "manual", 1, "legacy_shell")
        self.accept("manual-current", "manual", 2, "manual")
        for wait in ("old-gated", "old-legacy"):
            self.db.execute(
                "INSERT INTO gate_result VALUES (?,?,?,?,?)",
                ("result-" + wait, wait, "attempt-" + wait, NOW,
                 ' { "outcome" : "satisfied", "evidence": { "stdout": "雪\\n  café", '
                 '"nested": [ { "kind": "legacy_shell", "definition": {"argv": ["sh", "-c", "false"]} } ] } } '),
            )
        self.db.execute(
            "INSERT INTO legacy_wait_result VALUES ('legacy-result','old-legacy',?)",
            (' { "exit" : 0, "output": "  café 雪\\n", "evidence": {"definition": '
             '{ "kind": "legacy_shell", "nested": [{"shell":"false","unknown":[1,null]}]}} } ',),
        )
        self.db.execute("UPDATE issue SET last_check_exit=17,last_check_at=? WHERE id='manual'", (NOW,))
        self.db.execute("UPDATE issue SET last_check_exit=0 WHERE id='old'")
        self.db.commit()

    def issue(self, ident, *, state="open", command=None):
        closed = state == "closed"
        self.db.execute(
            "INSERT INTO issue(id,state,title,description,content,priority,difficulty,type,"
            "blocker_mode,waiting_reason,waiting_check,check_interval,next_check_at,wait_cwd,"
            "created_by,created_at,updated_at,closed_at,close_reason,epic) "
            "VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            (ident, state, "Issue " + ident, "  Original café 雪\n", '{ "kind": "fields", "values": {} }',
             "P1", "hard", "code-change", "any", "waiting for review" if state == "waiting" else None,
             command, 300, NOW if state == "waiting" else None, "/tmp/worktree 雪", HUMAN, NOW, NOW,
             NOW if closed else None, "done" if closed else None, "migration"),
        )

    def accept(self, ident, issue, revision, kind):
        payload = {
            "wait_id": ident, "revision": revision, "accepted_at": NOW, "kind": kind,
            "pending_work": "  Review café 雪\n", "obligations": {"issue_type": "code-change"},
        }
        if kind == "gated":
            payload.update({
                "gate": "fixture.report-ready", "definition_fingerprint": "sha256:exact-original",
                "inputs": {"report": "雪"}, "context": {"nested": {"kind": "legacy_shell"}},
                "handler": {"kind": "executable", "argv": ["touch", str(self.marker)], "protocol": "gate-v1"},
                "display": {"fields": [], "link_hosts": []},
                "schedule": {"interval_seconds": 300, "timeout_ms": 30000, "next_check_at": NOW},
                "on_pass": "wake", "purpose": "prerequisite",
            })
        elif kind != "manual":
            payload.update({
                "condition": "touch '" + str(self.marker) + "'", "interval": 300,
                "on_pass": "close", "cwd": "/tmp/worktree 雪",
                "definition": {"kind": "legacy_shell", "nested": [
                    {"argv": ["sh", "-c", "false"], "unknown": {"unicode": "雪", "null": None}}
                ]},
            })
        snapshot = " \n" + json.dumps(payload, ensure_ascii=False, indent=3) + "\n  "
        self.db.execute("INSERT INTO accepted_wait VALUES (?,?,?,?,?)", (ident, issue, revision, 11, snapshot))

    def migrate(self, *, validation=False, output=None):
        self.db.commit()
        return self.migration.migrate(self.source, output or self.output, validation=validation)

    def assert_healthy(self, conn):
        self.assertEqual(conn.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        self.assertEqual(conn.execute("PRAGMA foreign_key_check").fetchall(), [])

    def assert_refused(self, *, validation=False, message=None, output=None):
        self.db.commit()
        before = database_snapshot(self.source)
        source_bytes = self.source.read_bytes()
        with self.assertRaises((self.migration.MigrationError, FileExistsError)) as raised:
            self.migrate(validation=validation, output=output)
        if message:
            self.assertIn(message.lower(), str(raised.exception).lower())
        self.assertEqual(self.source.read_bytes(), source_bytes)
        self.assertEqual(database_snapshot(self.source), before)
        destination = output or self.output
        self.assertFalse((destination / "report.json").exists())
        backup = destination / "backup-v25.db"
        if backup.exists():
            self.assertEqual(database_snapshot(backup), before)
        self.assertFalse(self.marker.exists())

    def test_preserves_exact_history_attribution_relationships_and_unrelated_data(self):
        before = database_snapshot(self.source)
        source_bytes = self.source.read_bytes()
        accepted = rows(self.db, "accepted_wait")
        legacy = rows(self.db, "legacy_wait_result")
        gates = rows(self.db, "gate_result")
        issue_wait = sorted(self.db.execute("SELECT id,waiting_check,last_check_exit FROM issue"), key=repr)
        old_columns = [r[1] for r in self.db.execute("PRAGMA table_info(issue)")
                       if r[1] not in ("waiting_check", "last_check_exit")]
        old_issues = sorted(self.db.execute("SELECT " + ",".join(map(quoted, old_columns)) + " FROM issue"), key=repr)
        report = self.migrate()
        self.assertEqual(report["source_version"], 25)
        self.assertEqual(report["target_version"], 28)
        self.assertEqual(report["mode"], "offline")
        self.assertEqual(report["pending_gates"], [])
        self.assertEqual(report["removed_unsupported_waits"], 2)
        self.assertEqual(json.loads((self.output / "report.json").read_text()), report)
        self.assertEqual(report["backup_sha256"], hashlib.sha256((self.output / "backup-v25.db").read_bytes()).hexdigest())
        self.assertEqual(self.source.read_bytes(), source_bytes)
        self.assertEqual(database_snapshot(self.source), before)
        self.assertEqual(database_snapshot(self.output / "backup-v25.db"), before)
        with connect(self.output / "trk.db") as migrated:
            self.assert_healthy(migrated)
            self.assertEqual(migrated.execute("PRAGMA user_version").fetchone()[0], 28)
            for original, archived in (("accepted_wait", accepted), ("legacy_wait_result", legacy),
                                       ("gate_result", gates), ("issue_wait", issue_wait)):
                archive = "schema25_" + original
                self.assertEqual(rows(migrated, archive), archived)
                self.assertEqual(report["archived"][archive], len(archived))
            self.assertEqual(rows(migrated, "accepted_wait"), [r for r in accepted if r[0] not in ("old-legacy", "manual-older-legacy")])
            self.assertEqual(rows(migrated, "gate_result"), [r for r in gates if r[1] == "old-gated"])
            self.assertEqual(sorted(migrated.execute("SELECT " + ",".join(map(quoted, old_columns)) + " FROM issue"), key=repr), old_issues)
            self.assertEqual(migrated.execute("SELECT DISTINCT tags FROM issue").fetchall(), [("[]",)])
            names = {r[0] for r in migrated.execute("SELECT name FROM sqlite_schema WHERE type='table'")}
            self.assertNotIn("legacy_wait_result", names)
            for name, original_rows in before[2].items():
                if name not in ("issue", "accepted_wait", "gate_result", "legacy_wait_result"):
                    with self.subTest(table=name):
                        self.assertEqual(rows(migrated, name), original_rows)
            archive_fks = {
                (table, fk[2], fk[3], fk[4])
                for table in ("schema25_accepted_wait", "schema25_gate_result", "schema25_legacy_wait_result", "schema25_issue_wait")
                for fk in migrated.execute(f"PRAGMA foreign_key_list({quoted(table)})")
            }
            self.assertTrue({
                ("schema25_accepted_wait", "issue", "issue_id", "id"),
                ("schema25_accepted_wait", "claim", "original_claim", "id"),
                ("schema25_gate_result", "schema25_accepted_wait", "wait_id", "wait_id"),
                ("schema25_legacy_wait_result", "schema25_accepted_wait", "wait_id", "wait_id"),
                ("schema25_issue_wait", "issue", "id", "id"),
            }.issubset(archive_fks))
        self.assertFalse(self.marker.exists())

    def test_offline_output_remains_writable_and_updates_full_text_search(self):
        self.migrate()
        with connect(self.output / "trk.db") as conn:
            self.assertEqual(
                conn.execute("SELECT issue_id FROM search WHERE search MATCH 'other' "
                             "AND source='issue' AND issue_id='other'").fetchall(),
                [("other",)],
            )
            conn.execute("UPDATE issue SET title='Quiescent migration searchable' WHERE id='other'")
            conn.execute(
                "INSERT INTO event(issue_id,actor,at,op,payload) VALUES ('other',?,?,'note',?)",
                (HUMAN, NOW, '{"body":"Newlypublished migration note"}'),
            )
            conn.commit()
            self.assertEqual(
                conn.execute("SELECT issue_id FROM search WHERE search MATCH 'quiescent' "
                             "AND source='issue'").fetchall(),
                [("other",)],
            )
            self.assertEqual(
                conn.execute("SELECT issue_id FROM search WHERE search MATCH 'other' "
                             "AND source='issue' AND issue_id='other'").fetchall(),
                [],
            )
            self.assertEqual(
                conn.execute("SELECT issue_id FROM search WHERE search MATCH 'newlypublished' "
                             "AND source='note'").fetchall(),
                [("other",)],
            )
            with self.assertRaises(sqlite3.IntegrityError):
                conn.execute("UPDATE schema25_accepted_wait SET snapshot='{}' WHERE wait_id='old-manual'")
            conn.rollback()
            self.assertEqual(
                conn.execute("SELECT snapshot FROM schema25_accepted_wait WHERE wait_id='old-manual'").fetchone(),
                self.db.execute("SELECT snapshot FROM accepted_wait WHERE wait_id='old-manual'").fetchone(),
            )
            self.assert_healthy(conn)

    def test_archive_history_cannot_be_updated_or_deleted(self):
        self.migrate()
        with connect(self.output / "trk.db") as conn:
            for table in ("schema25_accepted_wait", "schema25_legacy_wait_result", "schema25_gate_result", "schema25_issue_wait"):
                first_column = conn.execute(f"PRAGMA table_info({quoted(table)})").fetchone()[1]
                for statement in (f"DELETE FROM {quoted(table)}", f"UPDATE {quoted(table)} SET {quoted(first_column)}={quoted(first_column)}"):
                    with self.subTest(sql=statement), self.assertRaises(sqlite3.IntegrityError):
                        conn.execute(statement)
                    conn.rollback()
            self.assert_healthy(conn)

    def test_pending_unsupported_latest_kind_or_legacy_command_refuses_both_modes(self):
        for kind, command in (("legacy_shell", None), ("future-executor", None),
                              ("manual", "touch '" + str(self.marker) + "'")):
            for validation in (False, True):
                with self.subTest(kind=kind, command=command, validation=validation):
                    self.db.execute("DELETE FROM accepted_wait WHERE wait_id='pending-unsupported'")
                    self.accept("pending-unsupported", "manual", 3, kind)
                    self.db.execute("UPDATE issue SET waiting_check=? WHERE id='manual'", (command,))
                    output = self.root / ("refused-" + kind + "-" + str(validation))
                    self.assert_refused(validation=validation, output=output)

    def test_pending_gated_wait_refuses_offline_but_validation_preserves_and_seals(self):
        self.accept("pending-gated", "manual", 3, "gated")
        self.assert_refused(output=self.root / "offline-refused")
        report = self.migrate(validation=True)
        self.assertEqual(report["mode"], "validation")
        self.assertIn("manual", report["pending_gates"])
        with connect(self.output / "trk.db") as conn:
            self.assertEqual(rows(conn, "accepted_wait"), [r for r in rows(self.db, "accepted_wait") if r[0] not in ("old-legacy", "manual-older-legacy")])
            for sql in (
                "UPDATE issue SET state='open',waiting_reason=NULL,next_check_at=NULL WHERE id='manual'",
                "UPDATE queue_setting SET enabled=1 WHERE id=1",
                "UPDATE worker_setting SET enabled=1 WHERE name='retired'",
                "UPDATE accepted_wait SET snapshot=snapshot WHERE wait_id='pending-gated'",
                "UPDATE gate_result SET snapshot=snapshot",
                "UPDATE claim SET lease_until=NULL WHERE id=11",
                "UPDATE run SET authority_generation=4 WHERE id='run-old'",
                "DELETE FROM dep WHERE src='old'",
                "INSERT INTO actor(id,kind,first_seen) VALUES ('human:new','human','now')",
            ):
                with self.subTest(sql=sql), self.assertRaisesRegex(sqlite3.DatabaseError, "validation.*read-only"):
                    conn.execute(sql)
                conn.rollback()
            self.assert_healthy(conn)
        self.assertFalse(self.marker.exists())

    def add_live_ownership(self, category):
        if category == "claim":
            self.db.execute("UPDATE issue SET state='claimed' WHERE id='other'")
            self.db.execute("INSERT INTO claim(id,issue_id,actor,claimed_at) VALUES (22,'other',?,?)", (AGENT, NOW))
        elif category == "run":
            self.db.execute("UPDATE run SET phase='waiting',ended_at=NULL,outcome=NULL WHERE id='run-old'")
        elif category == "session":
            self.db.execute("UPDATE run SET outcome='expired' WHERE id='run-old'")
            self.db.execute("UPDATE run_session SET revoked=0 WHERE run_id='run-old'")
        elif category == "worker":
            self.db.execute("UPDATE worker_attempt SET phase='started' WHERE id='worker-old'")
        elif category == "worker-enabled":
            self.db.execute("UPDATE worker_setting SET enabled=1 WHERE name='retired'")
        elif category == "queue-enabled":
            self.db.execute("UPDATE queue_setting SET enabled=1 WHERE id=1")
        elif category == "queue-supervisor":
            self.db.execute("UPDATE queue_supervisor SET supervisor=? WHERE id=1", ('{"pid":12345,"host":"fixture-host"}',))
        elif category == "queue-lock":
            self.db.execute("INSERT INTO check_lock(id,pid,host,started_at) VALUES (1,12345,'fixture-host',?)", (NOW,))
        elif category == "queue-watch":
            self.db.execute("INSERT INTO check_watch(pid,host,started_at,heartbeat_at) VALUES (12345,'fixture-host',?,?)", (NOW, NOW))
        else:
            raise AssertionError(category)

    def test_active_ownership_refuses_without_clearing_source_or_backup(self):
        pristine_db, pristine_source = self.db, self.source
        pristine = database_snapshot(pristine_source)
        for category in ("claim", "run", "session", "worker", "worker-enabled", "queue-enabled",
                         "queue-supervisor", "queue-lock", "queue-watch"):
            with self.subTest(category=category):
                self.source = self.root / f"source-{category}.db"
                self.db = connect(self.source)
                try:
                    pristine_db.backup(self.db)
                    self.add_live_ownership(category)
                    self.assert_refused(output=self.root / category)
                    self.assertTrue((self.root / category / "backup-v25.db").is_file())
                finally:
                    self.db.close()
                    self.db, self.source = pristine_db, pristine_source
        self.assertEqual(database_snapshot(pristine_source), pristine)

    def test_validation_preserves_live_authority_and_cannot_resume_it(self):
        self.add_live_ownership("claim")
        self.add_live_ownership("session")
        self.add_live_ownership("queue-enabled")
        self.add_live_ownership("worker")
        report = self.migrate(validation=True)
        self.assertTrue(any(report["ownership"].values()))
        with connect(self.output / "trk.db") as conn:
            for table in ("claim", "run", "run_session", "worker_attempt", "queue_setting"):
                self.assertEqual(rows(conn, table), rows(self.db, table))
                column = conn.execute(f"PRAGMA table_info({quoted(table)})").fetchone()[1]
                with self.subTest(table=table), self.assertRaisesRegex(sqlite3.DatabaseError, "validation.*read-only"):
                    conn.execute(f"UPDATE {quoted(table)} SET {quoted(column)}={quoted(column)}")
                conn.rollback()

    def test_ddl_failure_rolls_back_version_archives_and_destructive_changes(self):
        before = database_snapshot(self.source)
        execute_sql = self.migration.execute_sql
        injected = []

        def interrupt(conn, sql):
            execute_sql(conn, sql)
            if "legacy_wait_result" in sql and "DROP TABLE" in sql.upper():
                injected.append(True)
                raise sqlite3.OperationalError("injected migration interruption")

        with mock.patch.object(self.migration, "execute_sql", side_effect=interrupt):
            with self.assertRaises((sqlite3.DatabaseError, self.migration.MigrationError)):
                self.migrate()
        self.assertEqual(injected, [True], "failure must occur after destructive migration SQL")
        self.assertFalse((self.output / "report.json").exists())
        self.assertEqual(database_snapshot(self.source), before)
        self.assertEqual(database_snapshot(self.output / "backup-v25.db"), before)
        self.assertEqual(database_snapshot(self.output / "trk.db"), before)
        with connect(self.output / "trk.db") as conn:
            self.assert_healthy(conn)

    def test_process_interruption_recovers_transaction_and_allows_fresh_retry(self):
        before = database_snapshot(self.source)
        source_bytes = self.source.read_bytes()
        crash_at_v27 = """
import importlib.util
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("crashing_migration", sys.argv[1])
migration = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = migration
spec.loader.exec_module(migration)
execute_sql = migration.execute_sql

def interrupt(conn, sql):
    execute_sql(conn, sql)
    if "legacy_wait_result" in sql and "DROP TABLE" in sql.upper():
        os._exit(99)

migration.execute_sql = interrupt
migration.migrate(Path(sys.argv[2]), Path(sys.argv[3]))
"""
        result = subprocess.run(
            [sys.executable, "-c", crash_at_v27, str(SCRIPT), str(self.source), str(self.output)],
            cwd=self.root, capture_output=True, text=True, timeout=10, check=False,
        )
        self.assertEqual(result.returncode, 99, result.stderr)
        self.assertFalse((self.output / "report.json").exists())
        self.assertEqual(self.source.read_bytes(), source_bytes)
        self.assertEqual(database_snapshot(self.source), before)
        self.assertEqual(database_snapshot(self.output / "backup-v25.db"), before)
        # A writable connection lets SQLite recover any hot rollback journal.
        with connect(self.output / "trk.db") as conn:
            self.assert_healthy(conn)
        self.assertEqual(database_snapshot(self.output / "trk.db"), before)
        with self.assertRaises(FileExistsError):
            self.migrate()
        retry = self.root / "retry-after-crash"
        report = self.migrate(output=retry)
        self.assertEqual(report["target_version"], 28)
        self.assertEqual(database_snapshot(retry / "backup-v25.db"), before)
        with connect(retry / "trk.db") as conn:
            self.assert_healthy(conn)
            self.assertEqual(conn.execute("PRAGMA user_version").fetchone()[0], 28)
        self.assertEqual(self.source.read_bytes(), source_bytes)

    def test_repeat_and_preexisting_output_are_never_overwritten(self):
        self.migrate()
        preserved = {p.name: p.read_bytes() for p in self.output.iterdir() if p.is_file()}
        with self.assertRaises(FileExistsError):
            self.migrate(validation=True)
        self.assertEqual({p.name: p.read_bytes() for p in self.output.iterdir() if p.is_file()}, preserved)
        occupied = self.root / "occupied"
        occupied.mkdir()
        sentinel = occupied / "trk.db"
        sentinel.write_bytes(b"user-owned output, not sqlite")
        self.assert_refused(output=occupied)
        self.assertEqual(sentinel.read_bytes(), b"user-owned output, not sqlite")
        self.assertEqual(sorted(p.name for p in occupied.iterdir()), ["trk.db"])
        empty = self.root / "already-empty"
        empty.mkdir()
        self.assert_refused(output=empty)
        self.assertEqual(list(empty.iterdir()), [])

    def test_unsupported_versions_and_unknown_lossy_columns_are_rejected(self):
        for version in (0, 24, 26, 28, 99):
            with self.subTest(version=version):
                self.db.execute(f"PRAGMA user_version={version}")
                self.assert_refused(output=self.root / f"version-{version}")
        self.db.execute("PRAGMA user_version=25")
        for table in ("issue", "accepted_wait", "legacy_wait_result", "gate_result"):
            with self.subTest(table=table):
                self.db.execute(f"ALTER TABLE {quoted(table)} ADD COLUMN private_evidence TEXT")
                self.db.execute(f"UPDATE {quoted(table)} SET private_evidence='must not silently disappear'")
                self.assert_refused(output=self.root / ("unknown-column-" + table))
                self.db.execute(f"ALTER TABLE {quoted(table)} DROP COLUMN private_evidence")
        self.db.commit()

    def test_unknown_rebuilt_table_triggers_and_indexes_are_not_silently_lost(self):
        for table in ("issue", "legacy_wait_result"):
            for kind, definition in (
                ("trigger", f"CREATE TRIGGER user_guard BEFORE UPDATE ON {table} "
                 "BEGIN SELECT RAISE(ABORT, 'user invariant'); END"),
                ("index", f"CREATE INDEX user_lookup ON {table}("
                 + ("title" if table == "issue" else "snapshot") + ")"),
            ):
                with self.subTest(table=table, kind=kind):
                    self.db.execute(definition)
                    self.assert_refused(output=self.root / f"custom-{table}-{kind}")
                    self.db.execute(f"DROP {kind.upper()} "
                                    + ("user_guard" if kind == "trigger" else "user_lookup"))
                    self.db.commit()

    def test_historical_ddl_formatting_is_supported_but_changed_constraints_refuse(self):
        schema = FIXTURE.read_text().replace(
            "-- Legacy SQL fallback is inert: Ctx::create always supplies the configured type.\n", ""
        ).replace("closed_at        TEXT,\n  wake_count", "closed_at        TEXT, wake_count")
        for changed_constraint in (False, True):
            with self.subTest(changed_constraint=changed_constraint):
                source = self.root / f"formatting-{changed_constraint}.db"
                output = self.root / f"formatting-{changed_constraint}"
                text = schema.replace("length(title) > 0", "length(title) > 1") if changed_constraint else schema
                with connect(source) as conn:
                    conn.executescript(text)
                    conn.execute("INSERT INTO actor(id,kind,first_seen) VALUES (?,'human',?)", (HUMAN, NOW))
                    conn.execute("INSERT INTO issue(id,title,created_by,created_at,updated_at) VALUES ('kept','Original title',?,?,?)",
                                 (HUMAN, NOW, NOW))
                if changed_constraint:
                    with self.assertRaisesRegex(self.migration.MigrationError, "unsupported objects"):
                        self.migration.migrate(source, output)
                else:
                    self.migration.migrate(source, output)
                    with connect(output / "trk.db") as conn:
                        self.assertEqual(conn.execute("SELECT title,tags FROM issue").fetchall(),
                                         [("Original title", "[]")])

    def test_foreign_key_and_integrity_failures_never_publish_success(self):
        self.db.execute("PRAGMA foreign_keys=OFF")
        self.db.execute("INSERT INTO legacy_wait_result VALUES ('orphan','missing-wait','{}')")
        self.assert_refused(output=self.root / "broken-fk")
        corrupt = self.root / "corrupt.db"
        corrupt.write_bytes(b"not a SQLite database\n")
        before = corrupt.read_bytes()
        with self.assertRaises((sqlite3.DatabaseError, self.migration.MigrationError)):
            self.migration.migrate(corrupt, self.root / "broken-integrity")
        self.assertEqual(corrupt.read_bytes(), before)
        self.assertFalse((self.root / "broken-integrity" / "report.json").exists())

    def test_backup_includes_committed_wal_without_changing_source(self):
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA wal_autocheckpoint=0")
        self.db.execute("UPDATE issue SET title='Committed WAL café 雪' WHERE id='other'")
        self.db.commit()
        wal = Path(str(self.source) + "-wal")
        before = self.source.read_bytes(), wal.read_bytes()
        self.migrate()
        self.assertEqual((self.source.read_bytes(), wal.read_bytes()), before)
        with connect(self.output / "backup-v25.db") as conn:
            self.assertEqual(conn.execute("SELECT title FROM issue WHERE id='other'").fetchone()[0], "Committed WAL café 雪")
            self.assertEqual(conn.execute("PRAGMA user_version").fetchone()[0], 25)
        with connect(self.output / "trk.db") as conn:
            self.assertEqual(conn.execute("SELECT title FROM issue WHERE id='other'").fetchone()[0], "Committed WAL café 雪")

    def test_completed_manual_with_legacy_record_is_archived_not_reinterpreted(self):
        for index, record in enumerate((None, {"issue_id": "old", "wait_event": 32})):
            with self.subTest(legacy_record=record):
                ident = f"manual-legacy-record-{index}"
                snapshot = " \n" + json.dumps({
                    "wait_id": ident, "kind": "manual", "revision": index + 4,
                    "accepted_at": NOW, "pending_work": "Historical café 雪",
                    "legacy_record": record,
                }, ensure_ascii=False, indent=2) + "\n "
                self.db.execute("INSERT INTO accepted_wait VALUES (?,?,?,?,?)",
                                (ident, "old", index + 4, 11, snapshot))
                output = self.root / f"completed-legacy-record-{index}"
                self.migrate(output=output)
                with connect(output / "trk.db") as conn:
                    self.assertEqual(
                        conn.execute("SELECT snapshot FROM schema25_accepted_wait WHERE wait_id=?", (ident,)).fetchone(),
                        (snapshot,),
                    )
                    self.assertIsNone(conn.execute("SELECT wait_id FROM accepted_wait WHERE wait_id=?", (ident,)).fetchone())
                    self.assert_healthy(conn)

    def test_pending_manual_with_legacy_record_refuses_even_when_record_is_null(self):
        for index, record in enumerate((None, {"issue_id": "manual", "wait_event": 32})):
            ident = f"pending-legacy-record-{index}"
            snapshot = json.dumps({
                "wait_id": ident, "kind": "manual", "revision": index + 3,
                "accepted_at": NOW, "pending_work": "Await review", "legacy_record": record,
            })
            self.db.execute("INSERT INTO accepted_wait VALUES (?,?,?,?,?)",
                            (ident, "manual", index + 3, 11, snapshot))
            for validation in (False, True):
                with self.subTest(legacy_record=record, validation=validation):
                    self.assert_refused(
                        validation=validation,
                        output=self.root / f"pending-legacy-record-{index}-{validation}",
                    )

    def cli(self, *flags, output=None):
        self.db.commit()
        return subprocess.run([sys.executable, str(SCRIPT), str(self.source), str(output or self.output), *flags],
                              cwd=self.root, capture_output=True, text=True, timeout=10, check=False)

    def test_cli_requires_explicit_exclusive_mode_and_emits_json_report(self):
        for flags in ((), ("--offline", "--validation-copy")):
            with self.subTest(flags=flags):
                result = self.cli(*flags)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.output.exists())
        result = self.cli("--offline")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), json.loads((self.output / "report.json").read_text()))
        repeated = self.cli("--offline")
        self.assertEqual(repeated.returncode, 1)
        self.assertTrue(repeated.stderr)

    def test_cli_validation_is_sealed_and_pending_legacy_reports_error(self):
        self.accept("pending-gated", "manual", 3, "gated")
        result = self.cli("--validation-copy")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["mode"], "validation")
        with connect(self.output / "trk.db") as conn:
            with self.assertRaisesRegex(sqlite3.DatabaseError, "validation.*read-only"):
                conn.execute("UPDATE queue_setting SET enabled=1")
        self.accept("pending-legacy", "manual", 4, "legacy_shell")
        result = self.cli("--validation-copy", output=self.root / "legacy-refused")
        self.assertEqual(result.returncode, 1)
        self.assertTrue(result.stderr)
        self.assertFalse((self.root / "legacy-refused" / "report.json").exists())
        self.assertFalse(self.marker.exists())


if __name__ == "__main__":
    unittest.main()
