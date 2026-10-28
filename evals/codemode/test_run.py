import json
import tempfile
import unittest
from pathlib import Path

from run import fixture, measure, passed, redact, same


class EvalTests(unittest.TestCase):
    def test_fixtures_are_deterministic(self):
        for task in ("ledger", "regions", "logs", "small"):
            with (
                self.subTest(task=task),
                tempfile.TemporaryDirectory() as a,
                tempfile.TemporaryDirectory() as b,
            ):
                self.assertEqual(fixture(Path(a), task, 4), fixture(Path(b), task, 4))

    def test_exact_oracle_rejects_boolean_float_and_wrong_order(self):
        self.assertFalse(same(True, 1))
        self.assertFalse(same(1.0, 1))
        self.assertFalse(same(["b", "a"], ["a", "b"]))
        self.assertTrue(same({"x": [1, 2]}, {"x": [1, 2]}))

    def test_metrics_distinguish_failure_recovery_and_missing_result(self):
        events = [
            {
                "message": {
                    "tool_calls": [
                        {"id": "a", "name": "codemode"},
                        {"id": "b", "name": "codemode"},
                        {"id": "c", "name": "codemode"},
                    ]
                }
            },
            {
                "message": {
                    "role": "tool",
                    "tool_call_id": "a",
                    "failed": True,
                    "text": "syntax error",
                }
            },
            {
                "message": {
                    "role": "tool",
                    "tool_call_id": "b",
                    "failed": False,
                    "text": "ok",
                }
            },
        ]
        result = measure(events)
        self.assertFalse(result["first_program_ok"])
        self.assertTrue(result["recovered"])
        self.assertEqual(result["missing_program_results"], 1)
        self.assertEqual(result["program_errors"], ["syntax error"])
        self.assertIsNone(measure([])["first_program_ok"])

    def test_shell_script_metric_is_a_heuristic_not_all_shell(self):
        events = [
            {
                "message": {
                    "tool_calls": [
                        {"id": "s", "name": "shell", "arguments": {"command": "ls"}},
                        {
                            "id": "p",
                            "name": "shell",
                            "arguments": {"command": "python3 script.py"},
                        },
                    ]
                }
            },
            {
                "type": "codemode.call",
                "codemode_call": {
                    "call": {
                        "id": "n",
                        "name": "shell",
                        "arguments": {"command": "node tool.js"},
                    }
                },
            },
        ]
        result = measure(events)
        self.assertEqual(result["direct_shell"], 2)
        self.assertEqual(result["nested_shell"], 1)
        self.assertEqual(result["script_attempts"], 2)

    def test_success_before_failure_is_not_recovery(self):
        events = [
            {
                "message": {
                    "tool_calls": [
                        {"id": "a", "name": "codemode"},
                        {"id": "b", "name": "codemode"},
                    ]
                }
            },
            {"message": {"role": "tool", "tool_call_id": "a", "failed": False}},
            {
                "message": {
                    "role": "tool",
                    "tool_call_id": "b",
                    "failed": True,
                    "text": "bad",
                }
            },
        ]
        self.assertFalse(measure(events)["recovered"])

    def test_only_successful_complete_turn_can_pass(self):
        row = {
            "journal_status": "complete",
            "turn_status": "done",
            "exit": 0,
            "timed_out": False,
        }
        self.assertTrue(passed(row, 1, 1))
        for key, value in [
            ("turn_status", "error"),
            ("turn_status", "interrupted"),
            ("exit", 1),
            ("timed_out", True),
            ("journal_status", "missing"),
        ]:
            with self.subTest(key=key, value=value):
                self.assertFalse(passed(dict(row, **{key: value}), 1, 1))

    def test_redaction(self):
        self.assertNotIn("secret", redact(json.dumps({"key": "secret"}), "secret"))


if __name__ == "__main__":
    unittest.main()
