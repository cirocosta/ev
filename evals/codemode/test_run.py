import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

from run import fixture, main, measure, passed, redact, same, stop
from summarize import summarize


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
        self.assertFalse(result["recovered"])
        self.assertFalse(measure([events[0], events[2], events[1]])["recovered"])
        events.extend(
            [
                {"message": {"tool_calls": [{"id": "retry", "name": "codemode"}]}},
                {"message": {"role": "tool", "tool_call_id": "retry", "failed": False}},
            ]
        )
        self.assertTrue(measure(events)["recovered"])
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

    def test_shutdown_respects_shared_deadline(self):
        process = Mock(pid=123)
        process.poll.return_value = None
        process.wait.side_effect = [subprocess.TimeoutExpired("server", 3), 0]
        with (
            patch("run.os.killpg") as kill,
            patch("run.time.monotonic", side_effect=[16, 19]),
        ):
            stop(process, graceful=True, deadline=20)
        self.assertEqual(
            kill.call_args_list, [call(123, signal.SIGINT), call(123, signal.SIGKILL)]
        )
        self.assertEqual(
            process.wait.call_args_list, [call(timeout=3), call(timeout=1)]
        )

    def test_shutdown_handles_exit_during_escalation(self):
        process = Mock(pid=123)
        process.wait.side_effect = [subprocess.TimeoutExpired("server", 3), 0]
        with (
            patch("run.os.killpg", side_effect=[None, ProcessLookupError]),
            patch("run.time.monotonic", return_value=16),
        ):
            stop(process, deadline=20)
        self.assertEqual(process.wait.call_count, 2)

    def test_shutdown_signals_group_even_if_leader_exited(self):
        process = Mock(pid=123)
        process.poll.return_value = 0
        with (
            patch("run.os.killpg") as kill,
            patch("run.time.monotonic", return_value=16),
        ):
            stop(process, deadline=20)
        self.assertEqual(
            kill.call_args_list, [call(123, signal.SIGTERM), call(123, signal.SIGKILL)]
        )

    def test_shutdown_kills_term_ignoring_child_after_leader_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            marker = Path(directory) / "survived"
            child = (
                "import signal,time,pathlib; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
                "print('ready', flush=True); time.sleep(0.5); "
                f"pathlib.Path({str(marker)!r}).touch()"
            )
            leader = (
                "import subprocess,sys; "
                f"p=subprocess.Popen([sys.executable,'-c',{child!r}],stdout=subprocess.PIPE,text=True); "
                "p.stdout.readline(); print('ready',flush=True)"
            )
            process = subprocess.Popen(
                [sys.executable, "-c", leader],
                start_new_session=True,
                stdout=subprocess.PIPE,
                text=True,
            )
            try:
                self.assertEqual(process.stdout.readline().strip(), "ready")
                process.wait(timeout=2)
                stop(process, deadline=time.monotonic() + 2)
                time.sleep(0.6)
                self.assertFalse(
                    marker.exists(), "same-group child survived leader cleanup"
                )
            finally:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait(timeout=2)
                process.stdout.close()

    def test_summary_retains_invalid_journal_as_failed_case(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            case = root / "arm" / "small-0"
            case.mkdir(parents=True)
            (case.parent / "manifest.json").write_text(
                json.dumps({"tasks": ["small"], "seeds": [0]})
            )
            (case / "result.json").write_text(
                json.dumps(
                    {
                        "task": "small",
                        "seed": 0,
                        "answer": {"ids": ["b"]},
                        "expected": {"ids": ["b"]},
                        "wall_s": 1,
                        "exit": 0,
                    }
                )
            )
            (case / "journal.jsonl").write_text('{"type":')
            arm = summarize(root)[0]
            self.assertEqual(arm["correct"], 0)
            self.assertEqual(arm["cases"][0]["journal_status"], "invalid")

    def test_summary_counts_missing_and_malformed_expected_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            arm = root / "arm"
            case = arm / "small-0"
            case.mkdir(parents=True)
            (arm / "manifest.json").write_text(
                json.dumps({"tasks": ["small", "logs"], "seeds": [0]})
            )
            (case / "result.json").write_text("{")
            summary = summarize(root)[0]
            self.assertEqual(len(summary["cases"]), 2)
            self.assertEqual(summary["correct"], 0)
            self.assertEqual(
                {c["result_status"] for c in summary["cases"]}, {"invalid", "missing"}
            )

    def summary_fixture(self, events, **changes):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            case = root / "arm" / "small-0"
            case.mkdir(parents=True)
            (case.parent / "manifest.json").write_text(
                json.dumps({"tasks": ["small"], "seeds": [0]})
            )
            expected = fixture(None, "small", 0)[1]
            row = {
                "task": "small",
                "seed": 0,
                "expected": expected,
                "answer": expected,
                "wall_s": 1,
                "exit": 0,
                "timed_out": False,
                "cleanup_errors": [],
                **changes,
            }
            (case / "result.json").write_text(json.dumps(row))
            (case / "journal.jsonl").write_text(
                "\n".join(json.dumps(event) for event in events)
            )
            return summarize(root)[0]

    def test_summary_positive_and_negative_controls(self):
        events = [{"type": "turn.end", "turn_end": {"status": "done"}}]
        positive = self.summary_fixture(events)
        self.assertEqual(positive["correct"], 1)
        self.assertEqual(len(positive["cases"]), 1)
        self.assertEqual(positive["program_tasks"], 0)
        self.assertIsNone(positive["cases"][0]["first_program_ok"])
        for changes in [
            {"answer": {"ids": ["a"]}},
            {"expected": {"ids": ["a"]}, "answer": {"ids": ["a"]}},
            {"exit": 1},
            {"timed_out": True},
            {"cleanup_errors": ["TimeoutExpired"]},
        ]:
            with self.subTest(changes=changes):
                negative = self.summary_fixture(events, **changes)
                self.assertEqual(negative["correct"], 0)
                self.assertEqual(len(negative["cases"]), 1)
        for status in ("error", "interrupted"):
            with self.subTest(status=status):
                negative = self.summary_fixture(
                    [{"type": "turn.end", "turn_end": {"status": status}}]
                )
                self.assertEqual(negative["correct"], 0)

    def test_summary_missing_program_result_retains_usage_and_cannot_pass(self):
        summary = self.summary_fixture(
            [
                {"message": {"tool_calls": [{"id": "lost", "name": "codemode"}]}},
                {"type": "turn.end", "turn_end": {"status": "done"}},
            ]
        )
        self.assertEqual(len(summary["cases"]), 1)
        case = summary["cases"][0]
        self.assertIsNone(case["first_program_ok"])
        self.assertEqual(case["missing_program_results"], 1)
        self.assertEqual(summary["first_program_ok"], 0)
        for field, expected in (("correct", 0), ("program_tasks", 1)):
            with self.subTest(field=field):
                self.assertEqual(summary[field], expected)

    def test_summary_accounts_for_direct_and_nested_tool_evidence(self):
        direct_call = {"message": {"tool_calls": [{"id": "read", "name": "read_file"}]}}
        direct_result = {
            "message": {"role": "tool", "tool_call_id": "read", "failed": False}
        }
        outer_call = {
            "message": {"tool_calls": [{"id": "program", "name": "codemode"}]}
        }
        nested_call = {
            "type": "codemode.call",
            "codemode_call": {
                "parent": "program",
                "call": {"id": "nested", "name": "read_file"},
            },
        }
        nested_result = {
            "type": "codemode.result",
            "codemode_result": {
                "parent": "program",
                "call": "nested",
                "text": "ok",
                "failed": False,
            },
        }
        outer_result = {
            "message": {"role": "tool", "tool_call_id": "program", "failed": False}
        }
        done = {"type": "turn.end", "turn_end": {"status": "done"}}
        good = [outer_call, nested_call, nested_result, outer_result]
        for events in ([direct_call, direct_result], good):
            with self.subTest(positive=events):
                self.assertEqual(self.summary_fixture([*events, done])["correct"], 1)
        variants = {
            "missing direct result": [direct_call],
            "duplicate direct result": [direct_call, direct_result, direct_result],
            "duplicate direct identity": [direct_call, direct_call, direct_result],
            "result before call": [direct_result, direct_call],
            "missing nested result": [outer_call, nested_call, outer_result],
            "wrong nested parent": [
                outer_call,
                nested_call,
                {
                    "type": "codemode.result",
                    "codemode_result": {"parent": "wrong", "call": "nested"},
                },
                outer_result,
            ],
            "wrong nested identity": [
                outer_call,
                nested_call,
                {
                    "type": "codemode.result",
                    "codemode_result": {"parent": "program", "call": "wrong"},
                },
                outer_result,
            ],
            "malformed nested identity": [
                outer_call,
                nested_call,
                {
                    "type": "codemode.result",
                    "codemode_result": {"parent": "program", "call": []},
                },
                outer_result,
            ],
            "duplicate nested result": [*good[:3], nested_result, outer_result],
            "duplicate nested identity": [
                outer_call,
                nested_call,
                nested_call,
                nested_result,
                outer_result,
            ],
            "unknown nested outcome": [
                outer_call,
                nested_call,
                {
                    "type": "codemode.result",
                    "codemode_result": {
                        "parent": "program",
                        "call": "nested",
                        "interrupted": True,
                    },
                },
                outer_result,
            ],
        }
        for name, events in variants.items():
            with self.subTest(negative=name):
                summary = self.summary_fixture([*events, done])
                self.assertEqual(len(summary["cases"]), 1)
                self.assertEqual(summary["program_tasks"], int(events[0] == outer_call))
                self.assertEqual(summary["correct"], 0)

    def turn_identity_fixture(self):
        start = {"type": "turn.start"}
        done = {"type": "turn.end", "turn_end": {"status": "done"}}
        call = {"message": {"tool_calls": [{"id": "p", "name": "codemode"}]}}
        result = {"message": {"role": "tool", "tool_call_id": "p", "failed": False}}
        nested = {
            "type": "codemode.call",
            "codemode_call": {"parent": "p", "call": {"id": "n", "name": "read_file"}},
        }
        observed = {
            "type": "codemode.result",
            "codemode_result": {
                "parent": "p",
                "call": "n",
                "text": "ok",
                "failed": False,
            },
        }
        complete = [call, nested, observed, result]
        return start, done, call, result, nested, complete

    def test_summary_allows_completed_tool_id_reuse_across_turns(self):
        start, done, _call, _result, _nested, complete = self.turn_identity_fixture()
        summary = self.summary_fixture([start, *complete, done, start, *complete, done])
        self.assertEqual(summary["correct"], 1)
        case = summary["cases"][0]
        self.assertEqual(case["program_calls"], 2)
        self.assertEqual(case["missing_program_results"], 0)
        self.assertTrue(case["first_program_ok"])
        self.assertFalse(case["recovered"])

    def test_summary_retains_missing_results_at_turn_boundaries(self):
        start, done, call, result, nested, complete = self.turn_identity_fixture()
        for first in ([call], [call, nested, result]):
            for boundary in ([done, start], [start]):
                with self.subTest(missing=first, boundary=boundary):
                    summary = self.summary_fixture(
                        [start, *first, *boundary, *complete, done]
                    )
                    self.assertEqual(summary["correct"], 0)
                    self.assertEqual(summary["program_tasks"], 1)
                    case = summary["cases"][0]
                    self.assertEqual(case["program_calls"], 2)
                    if first == [call]:
                        self.assertEqual(case["missing_program_results"], 1)
                        self.assertIsNone(case["first_program_ok"])
                    else:
                        self.assertEqual(case["missing_nested_results"], 1)

    def test_summary_preserves_failure_recovery_with_reused_ids(self):
        start, done, call, result, _nested, _complete = self.turn_identity_fixture()
        failed = {
            "message": {
                "role": "tool",
                "tool_call_id": "p",
                "failed": True,
                "text": "first failure",
            }
        }
        summary = self.summary_fixture(
            [start, call, failed, done, start, call, result, done]
        )
        self.assertEqual(summary["correct"], 1)
        case = summary["cases"][0]
        self.assertFalse(case["first_program_ok"])
        self.assertTrue(case["recovered"])
        self.assertEqual(case["program_errors"], ["first failure"])

    def test_summary_rejects_duplicate_manifest_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            arm = Path(directory) / "arm"
            arm.mkdir()
            (arm / "manifest.json").write_text(
                json.dumps({"tasks": ["small", "small"], "seeds": [0]})
            )
            with self.assertRaises(ValueError):
                summarize(Path(directory))

    def test_summary_rejects_null_oracle_and_missing_answer(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            case = root / "arm" / "small-0"
            case.mkdir(parents=True)
            (case.parent / "manifest.json").write_text(
                json.dumps({"tasks": ["small"], "seeds": [0]})
            )
            (case / "result.json").write_text(
                json.dumps(
                    {
                        "task": "small",
                        "seed": 0,
                        "expected": None,
                        "wall_s": 1,
                        "exit": 0,
                    }
                )
            )
            (case / "journal.jsonl").write_text(
                json.dumps({"type": "turn.end", "turn_end": {"status": "done"}})
            )
            summary = summarize(root)[0]
            self.assertEqual(summary["correct"], 0)
            self.assertEqual(summary["cases"][0]["result_status"], "invalid")

    def test_live_run_requires_guest_acknowledgment_and_unique_cases(self):
        for extra in ([], ["--disposable-vm", "--tasks", "small,small"]):
            with tempfile.TemporaryDirectory() as directory:
                out = Path(directory) / "new"
                with (
                    patch(
                        "sys.argv",
                        [
                            "run.py",
                            "--binary",
                            "missing",
                            "--out",
                            str(out),
                            "--run",
                            *extra,
                        ],
                    ),
                    patch("sys.stderr", new_callable=io.StringIO),
                    patch("run.run") as send,
                    self.assertRaises(SystemExit) as error,
                ):
                    main()
                self.assertEqual(error.exception.code, 2)
                send.assert_not_called()
                self.assertFalse(out.exists())

    def test_redaction(self):
        self.assertNotIn("secret", redact(json.dumps({"key": "secret"}), "secret"))


if __name__ == "__main__":
    unittest.main()
