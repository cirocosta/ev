"""Portable test of the coverage rules; requires no X server or GPU."""
from pathlib import Path
import runpy
import unittest

draw_clock_coverage = runpy.run_path(str(Path(__file__).with_name("hardware-probe.py")))["draw_clock_coverage"]


def draw(serial, ns=None):
    return {"name": "GL commands issued", "args": {"serial": serial, "gl_draw_clock_ns": ns}}


class ClockCoverage(unittest.TestCase):
    def test_one_valid_sample_does_not_produce_percentiles(self):
        covered = draw_clock_coverage([draw(1, 4)] + [draw(i, 0) for i in range(2, 241)])
        self.assertEqual(covered, {"eligible": 240, "samples": 1,
                                  "missing_or_zero": 239, "percentiles_reported": False})

    def test_full_sample_population_reports_percentiles(self):
        covered = draw_clock_coverage([draw(i, i) for i in range(1, 101)])
        self.assertEqual(covered["missing_or_zero"], 0)
        self.assertEqual(covered["99"], 99)

    def test_duplicate_serial_is_not_valid_coverage(self):
        with self.assertRaises(ValueError):
            draw_clock_coverage([draw(3, 1), draw(3, 2)])


if __name__ == "__main__":
    unittest.main()
