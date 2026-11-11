"""Checks for the benchmark comparison's parsing, combining, and flags."""

import unittest

from perf_compare import combine, compare, parse_bench


def row(ns, ns_min=None, **counts):
    return {
        "workload": "w",
        "case": "c",
        "ns_median": ns,
        "ns_min": ns if ns_min is None else ns_min,
        **counts,
    }


def flags(base, head):
    (result,) = compare(combine([[base]]), combine([[head]]))
    return result[4]


class PerfCompare(unittest.TestCase):
    def test_parse_ignores_other_output(self):
        text = 'running 1 test\nEV_BENCH {"a": 1}\n| table |\nEV_BENCH {"a": 2}\n'
        self.assertEqual(parse_bench(text), [{"a": 1}, {"a": 2}])

    def test_rounds_take_min_time_and_median_counts(self):
        rounds = [
            [row(30, allocs_per_event=5.0)],
            [row(10, allocs_per_event=1.0)],
            [row(20, allocs_per_event=2.0)],
        ]
        got = combine(rounds)[("w", "c")]
        self.assertEqual((got["ns"], got["allocs_per_event"]), (10, 2.0))

    def test_time_flags_at_thresholds(self):
        self.assertEqual(flags(row(100), row(105)), [])
        self.assertEqual(flags(row(100), row(106)), ["warn"])
        self.assertEqual(flags(row(100), row(110)), ["warn"])
        self.assertEqual(flags(row(100), row(111)), ["slower"])
        self.assertEqual(flags(row(100), row(94)), ["faster"])
        self.assertEqual(flags(row(100), row(95)), [])

    def test_slowdown_needs_the_minimum_to_rise_too(self):
        self.assertEqual(flags(row(100, 100), row(150, 101)), ["noisy"])
        self.assertEqual(flags(row(100, 100), row(150, 150)), ["slower"])
        self.assertEqual(flags(row(100, 100), row(108, 101)), ["noisy"])

    def test_count_change_is_flagged_but_jitter_is_not(self):
        got = flags(row(100, allocs_per_event=31.6), row(100, allocs_per_event=32.6))
        self.assertEqual(got, ["allocs_per_event 31.6 -> 32.6"])
        jitter = row(100, allocs_per_event=31.604)
        self.assertEqual(flags(row(100, allocs_per_event=31.6), jitter), [])

    def test_switches_alone_do_not_mark_a_row(self):
        base, head = row(100, switches_per_event=1.0), row(100, switches_per_event=3.0)
        (result,) = compare(combine([[base]]), combine([[head]]))
        self.assertEqual(result[4], ["(switches_per_event 1 -> 3)"])
        self.assertEqual(result[5], "")

    def test_missing_count_is_not_flagged(self):
        self.assertEqual(flags(row(100), row(100, syncs_per_event=2.0)), [])

    def test_row_on_one_side(self):
        (result,) = compare(combine([[row(100)]]), {})
        self.assertEqual((result[4], result[5]), (["only in base"], "only"))


if __name__ == "__main__":
    unittest.main()
