"""Deadline gate regressions: runner-owned time only, with nanosecond precision."""

import copy
import json
from pathlib import Path
import runpy
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[1]
EXECUTABLE = ROOT / "bundles/standard/bin/deadline"
HANDLE = runpy.run_path(str(EXECUTABLE))["handle"]


def request():
    return {
        "protocol": "gate-v1",
        "inputs": {"after": "20m"},
        "context": {"deadline": "2026-12-05T20:20:00.123456789Z"},
        "execution": {
            "issue": "example", "wait_id": "wait-1", "revision": 7,
            "attempt_id": "attempt-1", "definition_fingerprint": "sha256:fixture",
            "accepted_at": "2026-12-05T20:00:00.123456789Z",
            "started_at": "2026-12-05T20:20:00.123456788Z",
            "pending_work": "Inspect report after cooldown", "timeout_ms": 30000,
        },
    }


class DeadlineTests(unittest.TestCase):
    def invoke(self, value):
        return subprocess.run([str(EXECUTABLE)], input=value, text=True,
                              capture_output=True, cwd=ROOT, timeout=5, check=False)

    def test_early_observation_preserves_deadline_and_evidence(self):
        value = request()
        before = copy.deepcopy(value)
        result = HANDLE(value)
        self.assertEqual(result["outcome"], "pending")
        self.assertEqual(result["facts"], {
            "accepted_at": {"type": "instant", "value": value["execution"]["accepted_at"]},
            "deadline": {"type": "instant", "value": value["context"]["deadline"]},
            "observed_at": {"type": "instant", "value": value["execution"]["started_at"]},
            "pending_work": {"type": "string", "value": value["execution"]["pending_work"]},
        })
        self.assertNotIn("receipt", result)
        self.assertEqual(value, before)
        value["execution"]["attempt_id"] = "attempt-2"
        value["execution"]["started_at"] = "2026-12-05T20:10:00Z"
        repeated = HANDLE(value)
        self.assertEqual(repeated["outcome"], "pending")
        self.assertEqual(repeated["facts"]["deadline"], result["facts"]["deadline"])

    def test_nanosecond_before_at_and_after(self):
        for observed, outcome in (
            ("2026-12-05T20:20:00.123456788Z", "pending"),
            ("2026-12-05T20:20:00.123456789Z", "satisfied"),
            ("2026-12-05T20:20:00.123456790Z", "satisfied"),
            ("2026-12-06T00:00:00Z", "satisfied"),
        ):
            with self.subTest(observed=observed):
                value = request()
                value["execution"]["started_at"] = observed
                self.assertEqual(HANDLE(value)["outcome"], outcome)

    def test_fraction_width_and_second_boundary_never_round_early(self):
        for observed, deadline, outcome in (
            ("2026-12-05T20:20:00.123456Z", "2026-12-05T20:20:00.123456001Z", "pending"),
            ("2026-12-05T20:19:59.999999999Z", "2026-12-05T20:20:00Z", "pending"),
            ("2026-12-05T20:20:00.100000000Z", "2026-12-05T20:20:00.1Z", "satisfied"),
            ("2026-12-05T20:20:00.000000001Z", "2026-12-05T20:20:00Z", "satisfied"),
        ):
            with self.subTest(observed=observed, deadline=deadline):
                value = request()
                value["context"]["deadline"] = deadline
                value["execution"]["started_at"] = observed
                self.assertEqual(HANDLE(value)["outcome"], outcome)

    def test_offset_instants_are_compared_as_utc(self):
        for observed, deadline, outcome in (
            ("2026-12-05T22:20:00.123456788+02:00", "2026-12-05T20:20:00.123456789Z", "pending"),
            ("2026-12-05T15:20:00.123456789-05:00", "2026-12-05T20:20:00.123456789Z", "satisfied"),
            ("2026-12-06T00:20:00+04:00", "2026-12-05T15:20:00-05:00", "satisfied"),
        ):
            with self.subTest(observed=observed):
                value = request()
                value["context"]["deadline"] = deadline
                value["execution"]["started_at"] = observed
                self.assertEqual(HANDLE(value)["outcome"], outcome)

    def test_full_jiff_year_range_and_gregorian_boundaries(self):
        for observed, deadline, outcome in (
            ("-009999-01-02T01:59:59Z", "-009999-01-02T02:00:00Z", "pending"),
            ("-000001-12-31T23:59:59.999999999Z", "0000-01-01T00:00:00Z", "pending"),
            ("0000-03-01T00:00:00Z", "0000-02-29T23:59:59.999999999Z", "satisfied"),
            ("1900-02-28T23:59:59.999999999Z", "1900-03-01T00:00:00Z", "pending"),
            ("2000-03-01T00:00:00Z", "2000-02-29T23:59:59.999999999Z", "satisfied"),
            ("9999-12-30T21:59:59.999999998Z", "9999-12-30T21:59:59.999999999Z", "pending"),
            ("9999-12-30T21:59:59.999999999Z", "9999-12-30T21:59:59.999999999Z", "satisfied"),
        ):
            with self.subTest(observed=observed):
                value = request()
                value["context"]["deadline"] = deadline
                value["execution"]["started_at"] = observed
                self.assertEqual(HANDLE(value)["outcome"], outcome)

    def test_inputs_cannot_recompute_deadline_or_override_runner_evidence(self):
        value = request()
        value["inputs"] = {"at": "0000-01-01T00:00:00Z", "after": "1ns"}
        value["context"]["started_at"] = "9999-12-30T21:59:59Z"
        value["context"]["accepted_at"] = "0000-01-01T00:00:00Z"
        value["context"]["pending_work"] = "not the accepted reason"
        value["execution"]["pending_work"] = "Read {{ literal }}; $(touch never)\nsecond line"
        result = HANDLE(value)
        self.assertEqual(result["outcome"], "pending")
        self.assertEqual(result["facts"]["pending_work"]["value"], value["execution"]["pending_work"])
        self.assertEqual(result["facts"]["accepted_at"]["value"], value["execution"]["accepted_at"])

    def test_executable_emits_one_gate_v1_result(self):
        value = request()
        value["execution"]["started_at"] = value["context"]["deadline"]
        completed = self.invoke(json.dumps(value))
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stderr, "")
        result = json.loads(completed.stdout)
        self.assertEqual(result["protocol"], "gate-v1")
        self.assertEqual(result["outcome"], "satisfied")
        self.assertEqual(result["facts"]["observed_at"]["value"], value["execution"]["started_at"])

    def test_missing_invalid_or_naive_runner_data_is_execution_failure(self):
        for section, key, replacement in (
            ("context", "deadline", None),
            ("context", "deadline", "2026-12-05T20:20:00"),
            ("context", "deadline", "1900-02-29T00:00:00Z"),
            ("context", "deadline", "2026-12-05T20:20:00.1234567891Z"),
            ("execution", "started_at", "not a clock reading"),
            ("execution", "accepted_at", None),
            ("execution", "pending_work", " \n"),
        ):
            with self.subTest(section=section, key=key, replacement=replacement):
                value = request()
                value[section][key] = replacement
                completed = self.invoke(json.dumps(value))
                self.assertNotEqual(completed.returncode, 0)
                self.assertEqual(completed.stdout, "")
                self.assertIn("Invalid deadline request", completed.stderr)

    def test_unsupported_protocol_and_duplicate_json_are_rejected(self):
        value = request()
        value["protocol"] = "gate-v2"
        for payload in (json.dumps(value), '{"protocol":"gate-v1","protocol":"gate-v1"}'):
            with self.subTest(payload=payload):
                completed = self.invoke(payload)
                self.assertNotEqual(completed.returncode, 0)
                self.assertEqual(completed.stdout, "")


if __name__ == "__main__":
    unittest.main()
