import itertools
import json
import tempfile
import unittest
from pathlib import Path

from view_scroll_perf import frames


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


if __name__ == "__main__":
    unittest.main()
