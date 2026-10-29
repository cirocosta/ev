import argparse
import itertools
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from view_scroll_perf import frames, main


class FrameTraceTests(unittest.TestCase):
    def read(self, text: str) -> list[dict]:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "trace.json"
            path.write_text(text)
            return frames(path)

    def test_complete_trace_selects_only_completed_frames(self):
        event = {"name": "frame", "ph": "X", "ts": 1000, "dur": 5}
        text = (
            "["
            + json.dumps(event)
            + ",\n"
            + json.dumps({"name": "row", "ph": "X"})
            + "\n]"
        )
        self.assertEqual(self.read(text), [event])

    def test_last_partial_write_does_not_discard_completed_frames(self):
        event = {"name": "frame", "ph": "X", "ts": 1000, "dur": 5}
        self.assertEqual(self.read("[" + json.dumps(event) + ',\n{"name":'), [event])

    def test_malformed_interior_event_is_not_silently_ignored(self):
        with self.assertRaises(json.JSONDecodeError):
            self.read('[{"name":\n{"name":"frame","ph":"X"}\n]')

    def test_published_summaries_match_raw_samples(self):
        evidence = Path(__file__).resolve().parents[1] / "docs" / "performance"
        fixtures = [
            evidence / f"scroll-{fixture}.json" for fixture in ["short", "long"]
        ]
        if not all(path.exists() for path in fixtures):
            self.skipTest("published scroll fixtures are absent from this checkout")
        for fixture in ["short", "long"]:
            data = json.loads((evidence / f"scroll-{fixture}.json").read_text())
            for pair in data["runs"]:
                for run in pair:
                    with self.subTest(
                        fixture=fixture, pair=run["pair"], variant=run["variant"]
                    ):
                        samples = run["samples"]
                        self.assertEqual(run["frames"], len(samples))
                        gaps = sorted(
                            (b[0] - a[0]) / 1000 for a, b in itertools.pairwise(samples)
                        )
                        durations = sorted(sample[1] / 1000 for sample in samples)
                        self.assertAlmostEqual(
                            run["gap_p95_ms"], gaps[int(len(gaps) * 0.95)], places=6
                        )
                        self.assertAlmostEqual(
                            run["frame_p95_ms"],
                            durations[int(len(durations) * 0.95)],
                            places=6,
                        )
                        self.assertEqual(
                            run["gaps_over_25ms"], sum(gap > 25 for gap in gaps)
                        )

    def test_empty_trace_has_no_samples(self):
        self.assertEqual(self.read("[]"), [])


class WheelIntervalTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.args = argparse.Namespace(
            trace=root / "trace.json",
            log=root / "viewer.log",
            input=root / "driver",
            output=root / "report.json",
            pid=42,
            x=10.0,
            y=20.0,
            count=240,
            pixels=-2,
            hz=120.0,
        )
        self.base_ms = 1_700_000_000_000.0
        self.prefix = [
            {"name": "thread_name", "ph": "M", "tid": 42, "args": {"name": "main"}},
            {"name": "app", "ph": "i", "ts": 100_000},
            {"name": "fonts", "ph": "i", "ts": 200_000},
            self.frame(500_000),
        ]
        self.args.log.write_text(
            "\n".join(
                json.dumps(
                    {
                        "startup": name,
                        "ms": ms,
                        "unix_ms": self.base_ms + ms,
                    }
                )
                for name, ms in [("app", 100), ("fonts", 200)]
            )
        )
        self.metadata = {
            "pid": 42,
            "posted": 240,
            "pixels": -2,
            "hz": 120.0,
            "x": 10.0,
            "y": 20.0,
            "first_posted_unix_ms": self.base_ms + 2000,
            "last_posted_unix_ms": self.base_ms + 4000,
            "first_posted_uptime_s": 100.0,
            "last_posted_uptime_s": 102.0,
        }
        self.measured = [self.frame(2_010_000 + i * 16_667) for i in range(110)]
        self.tail = self.measured + [
            {"name": "row", "ph": "X", "ts": 4_100_000, "dur": 1}
        ]

    @staticmethod
    def frame(ts, dur=500):
        return {"name": "frame", "ph": "X", "ts": ts, "dur": dur, "tid": 42}

    def run_collection(self):
        self.args.trace.write_text(
            "[" + ",\n".join(map(json.dumps, self.prefix)) + ",\n"
        )

        def driver(*args, **kwargs):
            with self.args.trace.open("a") as trace:
                trace.write(",\n".join(map(json.dumps, self.tail)) + ',\n{"name":')
            return subprocess.CompletedProcess(
                args[0], 0, stdout=json.dumps(self.metadata)
            )

        with (
            patch("argparse.ArgumentParser.parse_args", return_value=self.args),
            patch("view_scroll_perf.subprocess.run", side_effect=driver) as run,
            patch("view_scroll_perf.time.sleep"),
            patch(
                "view_scroll_perf.time.time",
                side_effect=[
                    (self.base_ms + 1990) / 1000,
                    (self.base_ms + 4010) / 1000,
                ],
            ),
            patch("builtins.print"),
        ):
            main()
            run.assert_called_once()
        return json.loads(self.args.output.read_text())

    def test_buffered_pre_run_events_are_excluded_by_event_time(self):
        self.tail = [
            self.frame(1_000_000),
            self.frame(1_999_500, 1000),
            *self.measured,
            self.frame(3_999_900, 500),
            self.frame(4_100_000),
        ]
        report = self.run_collection()
        self.assertEqual(report["frames_raw"], self.measured)
        self.assertEqual(report["frames"], 110)
        self.assertEqual(report["gaps_over_25ms"], 0)

    def test_real_early_stall_inside_interval_is_not_trimmed(self):
        self.measured[1:] = [
            dict(event, ts=event["ts"] + 100_000) for event in self.measured[1:]
        ]
        self.tail = self.measured + [self.frame(4_100_000)]
        report = self.run_collection()
        self.assertEqual(report["frames_raw"], self.measured)
        self.assertEqual(report["gaps_over_25ms"], 1)

    def test_buffered_tail_is_reported_as_unconfirmed(self):
        self.tail = self.measured
        report = self.run_collection()
        self.assertFalse(report["coverage"]["trace_reaches_interval_end"])
        self.assertGreater(report["coverage"]["trailing_unobserved_ms"], 100)

    def test_trace_past_interval_confirms_collection_not_physical_fps(self):
        report = self.run_collection()
        self.assertTrue(report["coverage"]["trace_reaches_interval_end"])
        self.assertEqual(report["measurement"], "CPU frame cadence")
        self.assertEqual(report["coverage"]["leading_unobserved_ms"], 10)

    def test_missing_anchor_fails_before_driver(self):
        self.args.log.write_text("")
        with self.assertRaisesRegex(ValueError, "anchor"):
            self.run_collection()

    def test_mismatched_startup_log_fails_before_driver(self):
        self.prefix[1]["ts"] = 300_000
        with self.assertRaisesRegex(ValueError, "anchor"):
            self.run_collection()

    def test_mismatched_trace_pid_fails_before_driver(self):
        self.prefix[0]["tid"] = 99
        with self.assertRaisesRegex(ValueError, "PID"):
            self.run_collection()

    def test_missing_or_mismatched_driver_metadata_fails(self):
        for key, value in [
            ("posted", 1),
            ("pid", 99),
            ("first_posted_unix_ms", None),
            ("hz", float("nan")),
        ]:
            with self.subTest(key=key):
                original = self.metadata.copy()
                self.metadata[key] = value
                with self.assertRaisesRegex(ValueError, "driver"):
                    self.run_collection()
                self.metadata = original

    def test_driver_clock_discontinuity_fails(self):
        self.metadata["last_posted_uptime_s"] = 103.0
        with self.assertRaisesRegex(ValueError, "clock"):
            self.run_collection()

    def test_exact_frame_boundaries_are_included(self):
        first = self.frame(2_000_000)
        last = self.frame(3_999_500)
        self.tail = [first, *self.measured, last, self.frame(4_100_000)]
        report = self.run_collection()
        self.assertEqual(report["frames_raw"], [first, *self.measured, last])

    def test_startup_anchor_clock_disagreement_fails(self):
        self.args.log.write_text(
            "\n".join(
                [
                    json.dumps(
                        {"startup": "app", "ms": 100, "unix_ms": self.base_ms + 100}
                    ),
                    json.dumps(
                        {"startup": "fonts", "ms": 200, "unix_ms": self.base_ms + 1200}
                    ),
                ]
            )
        )
        with self.assertRaisesRegex(ValueError, "anchor clocks"):
            self.run_collection()

    def test_empty_collection_reports_null_metrics(self):
        self.tail = []
        report = self.run_collection()
        self.assertEqual(report["frames_raw"], [])
        self.assertIsNone(report["frame_p95_ms"])
        self.assertIsNone(report["coverage"]["leading_unobserved_ms"])
        self.assertTrue(report["warnings"])

    def test_invalid_completed_frame_duration_is_rejected(self):
        self.tail = [self.frame(2_010_000, -5)]
        with self.assertRaisesRegex(ValueError, "duration"):
            self.run_collection()

    def test_sparse_collection_has_no_invented_cadence(self):
        self.tail = [self.measured[0]]
        report = self.run_collection()
        self.assertEqual(report["frames"], 1)
        self.assertIsNone(report["gap_p50_ms"])
        self.assertIsNone(report["gap_p95_ms"])


if __name__ == "__main__":
    unittest.main()
