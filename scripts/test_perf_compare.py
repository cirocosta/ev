"""Checks for the benchmark comparison's parsing, combining, and flags."""

import shlex
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from json import JSONDecodeError
from subprocess import CompletedProcess
from unittest.mock import Mock, patch

from perf_compare import (
    bench,
    combine,
    compare,
    parse_bench,
    render,
    run,
    unreported,
    wait_quiet,
)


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


def summary(rows):
    return render(rows, False).splitlines()[-1]


class PerfCompare(unittest.TestCase):
    def test_run_logs_argument_boundaries_without_changing_the_command(self):
        cmd = ["git", "worktree", "add", "target dir/it's here", ""]
        log = StringIO()
        with patch("perf_compare.subprocess.run") as execute, redirect_stderr(log):
            self.assertIs(run(cmd, text=True), execute.return_value)
        execute.assert_called_once_with(cmd, check=False, text=True)
        self.assertTrue(log.getvalue().startswith("+ "))
        self.assertEqual(shlex.split(log.getvalue()[2:]), cmd)

    def test_bench_sets_the_counts_flag_only_for_counting_rounds(self):
        finished = CompletedProcess(["bench-bin"], 0, "", "")
        args = ("head", ["bench-bin"], Mock(), "case", "", 2, 0)
        with (
            patch.dict("perf_compare.os.environ", {"EV_PERF_COUNTS": "inherited"}),
            patch("perf_compare.run", return_value=finished) as execute,
            patch("perf_compare.wait_quiet") as quiet,
        ):
            bench(*args)
            bench(*args, counts=True)
        timed, counted = execute.call_args_list
        self.assertNotIn("EV_PERF_COUNTS", timed.kwargs["env"])
        self.assertEqual(counted.kwargs["env"]["EV_PERF_COUNTS"], "1")
        quiet.assert_called_once_with(2, 0)

    def test_bench_failure_reports_the_last_twenty_lines_of_each_stream(self):
        stdout = [f"out {i}" for i in range(22)]
        stderr = [f"err {i}" for i in range(22)]
        failed = CompletedProcess(
            ["bench-bin"], 7, "\n".join(stdout) + "\n", "\n".join(stderr) + "\n"
        )
        with patch("perf_compare.run", return_value=failed):
            with self.assertRaises(SystemExit) as exit:
                bench("head", ["bench-bin"], Mock(), "case", "", 2, 0, counts=True)
        self.assertEqual(
            str(exit.exception).splitlines(),
            [
                "head bench bench-bin exited 7:",
                "stdout:",
                *stdout[2:],
                "stderr:",
                *stderr[2:],
            ],
        )

    def test_wait_quiet_counts_dirty_and_writeback_at_the_threshold(self):
        log = StringIO()
        with (
            patch("perf_compare.os.getloadavg", return_value=(0, 0, 0)),
            patch("perf_compare.Path") as path,
            patch("perf_compare.time") as clock,
            redirect_stdout(log),
        ):
            path.return_value.read_text.side_effect = [
                "Unrelated: unavailable\nDirty: 8192 kB\nWriteback: 8192 kB\n",
                FileNotFoundError,
            ]
            clock.monotonic.side_effect = [0, 0, 1]
            wait_quiet(load=2, wait=5)
        clock.sleep.assert_called_once_with(1)
        self.assertEqual(log.getvalue(), "waited 1s for a quiet host\n")

    def test_wait_quiet_does_not_sleep_below_the_memory_threshold(self):
        for meminfo in (
            "Dirty: 8191 kB\nWriteback: 8192 kB\n",
            "Dirty: 16383 kB\n",
            "Writeback: 16383 kB\n",
        ):
            log = StringIO()
            with (
                self.subTest(meminfo=meminfo),
                patch("perf_compare.os.getloadavg", return_value=(0, 0, 0)),
                patch("perf_compare.Path") as path,
                patch("perf_compare.time") as clock,
                redirect_stdout(log),
            ):
                path.return_value.read_text.return_value = meminfo
                clock.monotonic.side_effect = [0, 0, 5]
                wait_quiet(load=2, wait=5)
                clock.sleep.assert_not_called()
                self.assertEqual(log.getvalue(), "")

    def test_wait_quiet_warns_and_proceeds_at_the_deadline(self):
        log = StringIO()
        with (
            patch("perf_compare.os.getloadavg", return_value=(2, 0, 0)),
            patch("perf_compare.Path") as path,
            patch("perf_compare.time") as clock,
            redirect_stdout(log),
        ):
            clock.monotonic.side_effect = [10, 10, 10.75]
            wait_quiet(load=2, wait=0.75)
        path.assert_not_called()
        clock.sleep.assert_called_once_with(0.75)
        self.assertEqual(
            log.getvalue(), "warning: host still busy after 1s, running anyway\n"
        )

    def test_parse_ignores_other_output(self):
        text = (
            'running 1 test\nEV_BENCH {"a": 1}\n| table |\n'
            'diagnostic: EV_BENCH {"a": 99}\nEV_BENCH\t{"a": 98}\n'
            'EV_BENCH {"a": 2}\n'
        )
        self.assertEqual(parse_bench(text), [{"a": 1}, {"a": 2}])

    def test_parse_preserves_unicode_separators_inside_records(self):
        text = 'EV_BENCH {"case": "a\u2028b\u2029c"}\r\nEV_BENCH {"case": "next"}'
        self.assertEqual(
            parse_bench(text), [{"case": "a\u2028b\u2029c"}, {"case": "next"}]
        )

    def test_parse_rejects_malformed_benchmark_records(self):
        text = 'EV_BENCH {"a": 1}\nEV_BENCH {"a":\nEV_BENCH {"a": 2}\n'
        with self.assertRaises(JSONDecodeError):
            parse_bench(text)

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
        self.assertEqual(flags(row(100, 100), row(150, 105)), ["noisy"])
        self.assertEqual(flags(row(100, 100), row(150, 106)), ["slower"])
        self.assertEqual(flags(row(100, 100), row(108, 101)), ["noisy"])

    def test_count_change_is_flagged_but_jitter_is_not(self):
        got = flags(row(100, allocs_per_event=31.6), row(100, allocs_per_event=32.6))
        self.assertEqual(got, ["allocs_per_event 31.6 -> 32.6"])
        jitter = row(100, allocs_per_event=31.604)
        self.assertEqual(flags(row(100, allocs_per_event=31.6), jitter), [])

    def test_allocation_bytes_use_a_relative_threshold(self):
        more = row(100, alloc_bytes_per_event=10000)
        at_threshold = row(100, alloc_bytes_per_event=9900)
        above_threshold = row(100, alloc_bytes_per_event=9899)
        self.assertEqual(flags(at_threshold, more), [])
        self.assertEqual(flags(more, at_threshold), [])
        self.assertEqual(
            flags(above_threshold, more), ["alloc_bytes_per_event 9899 -> 10000"]
        )

    def test_switches_alone_do_not_mark_a_row(self):
        base = combine([[row(100)]], [row(1, switches_per_event=1.0)])
        head = combine([[row(100)]], [row(1, switches_per_event=3.0)])
        (result,) = compare(base, head)
        self.assertEqual(result[4], ["(switches_per_event 1 -> 3)"])
        self.assertEqual(result[5], "")
        self.assertIn(" 0 with count changes", summary([result]))

    def test_quiet_rows_only_show_in_the_table_with_show_all(self):
        timed = combine([[row(100)]])
        rows = compare(timed, timed)
        hidden = render(rows, False)
        header, detail, totals = render(rows, True).splitlines()
        self.assertEqual(
            header.split(), ["workload", "case", "base", "head", "change", "flags"]
        )
        self.assertEqual(
            detail.split(), ["w", "c", "100.00", "ns", "100.00", "ns", "+0.0%"]
        )
        self.assertEqual(hidden, totals)

    def test_summary_counts_marked_count_changes(self):
        base, head = row(100, allocs_per_event=1.0), row(100, allocs_per_event=2.0)
        rows = compare(combine([[base]]), combine([[head]]))
        self.assertIn(" 1 with count changes", summary(rows))

    def test_system_counts_come_from_the_counts_run(self):
        timed = [row(10, syncs_per_event=9.0, allocs_per_event=1.0)]
        counted = [row(99, syncs_per_event=2.0, allocs_per_event=7.0)]
        got = combine([timed], counted)[("w", "c")]
        want = (10, 2.0, 1.0)
        self.assertEqual(
            (got["ns"], got["syncs_per_event"], got["allocs_per_event"]), want
        )

    def test_counts_run_does_not_add_untimed_cases(self):
        counted = [{**row(99, syncs_per_event=2.0), "case": "untimed"}]
        self.assertEqual(combine([[row(10)]], counted), combine([[row(10)]]))

    def test_absent_count_is_reported_and_not_flagged(self):
        base = combine([[row(100, allocs_per_event=1.0)]])
        head = combine([[row(100)]], [row(1, syncs_per_event=2.0)])
        self.assertIn("syncs_per_event", unreported(base))
        self.assertNotIn("syncs_per_event", unreported(head))
        self.assertEqual(compare(base, head)[0][4], [])

    def test_row_on_one_side(self):
        (result,) = compare(combine([[row(100)]]), {})
        self.assertEqual(result[1:6], (100, None, None, ["only in base"], "only"))
        (result,) = compare({}, combine([[row(100)]]))
        self.assertEqual(result[1:6], (None, 100, None, ["only in head"], "only"))
        self.assertIn("0 compared", summary([result]))

    def test_row_on_one_side_lists_its_counts(self):
        head = combine(
            [[row(100, allocs_per_event=3.0)]], [row(1, syncs_per_event=2.0)]
        )
        (result,) = compare({}, head)
        want = ["only in head", "allocs_per_event 3", "syncs_per_event 2"]
        self.assertEqual(result[4], want)


if __name__ == "__main__":
    unittest.main()
