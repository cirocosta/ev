//! The rules that decide whether a case passed, against its baseline
//! entry and its budget.

use crate::stats::Stats;

/// Slower than baseline by more than this share of it ...
const SLOWER_PERCENT: u64 = 30;
/// ... and by more than this many nanoseconds.
const SLOWER_FLOOR_NS: u64 = 20_000;
/// A max this many times the baseline max ...
const MAX_FACTOR: u64 = 2;
/// ... and this much over it, needs at least this many samples to count.
const MAX_FLOOR_NS: u64 = 1_000_000;
const MAX_MIN_SAMPLES: u64 = 20;
/// Allocation growth beyond this percent ...
const ALLOCS_PERCENT: u64 = 1;
/// ... and this many allocations.
const ALLOCS_FLOOR: u64 = 2;
/// Instruction growth beyond this percent ...
const INSTR_PERCENT: u64 = 10;
/// ... and this many instructions.
const INSTR_FLOOR: u64 = 20_000;

/// What this run can measure and how busy the machine is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Env {
    pub counting: bool,
    pub instructions: bool,
    /// Under load, timing failures are only warnings.
    pub loaded: bool,
}

/// One rule that tripped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    Slower,
    Max,
    OverBudget,
    Allocs,
    Instr,
}

impl Finding {
    fn word(self) -> &'static str {
        match self {
            Self::Slower => "SLOWER",
            Self::Max => "MAX",
            Self::OverBudget => "OVER BUDGET",
            Self::Allocs => "ALLOCS",
            Self::Instr => "INSTR",
        }
    }

    fn warning_word(self) -> &'static str {
        match self {
            Self::Slower => "warn:slower",
            _ => "warn:max",
        }
    }
}

/// The verdict on one case.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Outcome {
    pub failures: Vec<Finding>,
    pub warnings: Vec<Finding>,
    pub new: bool,
}

impl Outcome {
    pub fn failed(&self) -> bool {
        !self.failures.is_empty()
    }

    /// The report's result word: failures first, then warnings.
    pub fn word(&self) -> String {
        let words: Vec<&str> = if self.failed() {
            self.failures.iter().map(|f| f.word()).collect()
        } else {
            self.warnings.iter().map(|f| f.warning_word()).collect()
        };
        match (words.is_empty(), self.new) {
            (false, _) => words.join(","),
            (true, true) => "new".into(),
            (true, false) => "ok".into(),
        }
    }
}

/// Checks `stats` against its budget and, when there is one, `base`.
pub(crate) fn compare(stats: &Stats, base: Option<&Stats>, budget_ns: u64, env: Env) -> Outcome {
    let mut out = Outcome {
        new: base.is_none(),
        ..Outcome::default()
    };
    // timing findings degrade to warnings under load.
    let timing = if env.loaded {
        &mut out.warnings
    } else {
        &mut out.failures
    };
    if let Some(base) = base {
        if stats.p95_ns * 100 > base.p95_ns * (100 + SLOWER_PERCENT)
            && stats.p95_ns > base.p95_ns + SLOWER_FLOOR_NS
        {
            timing.push(Finding::Slower);
        }
        if stats.samples >= MAX_MIN_SAMPLES
            && stats.max_ns > base.max_ns * MAX_FACTOR
            && stats.max_ns > base.max_ns + MAX_FLOOR_NS
        {
            timing.push(Finding::Max);
        }
    }
    if stats.p95_ns > budget_ns {
        out.failures.push(Finding::OverBudget);
    }
    if let Some(base) = base {
        if env.counting
            && stats.allocs * 100 > base.allocs * (100 + ALLOCS_PERCENT)
            && stats.allocs > base.allocs + ALLOCS_FLOOR
        {
            out.failures.push(Finding::Allocs);
        }
        if env.instructions
            && stats.instructions != 0
            && base.instructions != 0
            && stats.instructions * 100 > base.instructions * (100 + INSTR_PERCENT)
            && stats.instructions > base.instructions + INSTR_FLOOR
        {
            out.failures.push(Finding::Instr);
        }
    }
    out
}

#[allow(clippy::cast_precision_loss)] // counts are far below 2^52
/// Percent change from `base` to `now`; `None` when `base` is zero.
pub(crate) fn percent_change(now: u64, base: u64) -> Option<f64> {
    (base != 0).then(|| (now as f64 - base as f64) * 100.0 / base as f64)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn stats() -> Stats {
        Stats {
            p50_ns: 100_000,
            p95_ns: 200_000,
            p99_ns: 250_000,
            max_ns: 300_000,
            samples: 100,
            over_8ms: 0,
            over_16ms: 0,
            allocs: 100,
            allocs_max: 100,
            allocs_total: 0,
            alloc_bytes: 1000,
            instructions: 1_000_000,
            notes: BTreeMap::new(),
        }
    }

    const CALM: Env = Env {
        counting: true,
        instructions: true,
        loaded: false,
    };
    const BUDGET: u64 = 10_000_000;

    fn run(edit: impl FnOnce(&mut Stats), env: Env) -> Outcome {
        let base = stats();
        let mut now = stats();
        edit(&mut now);
        compare(&now, Some(&base), BUDGET, env)
    }

    #[test]
    fn unchanged_is_ok() {
        let out = run(|_| {}, CALM);
        assert_eq!(out.word(), "ok");
    }

    #[test]
    fn slower_needs_percent_and_floor() {
        // +30% exactly: not more than 30%.
        assert!(!run(|s| s.p95_ns = 260_000, CALM).failed());
        assert!(run(|s| s.p95_ns = 260_001, CALM).failed());
        // +100% but under the 20 us floor.
        let tiny = |s: &mut Stats| s.p95_ns = 30_000;
        let mut base = stats();
        base.p95_ns = 15_000;
        let mut now = stats();
        tiny(&mut now);
        assert!(!compare(&now, Some(&base), BUDGET, CALM).failed());
    }

    #[test]
    fn max_needs_samples_factor_and_floor() {
        assert_eq!(run(|s| s.max_ns = 2_000_000, CALM).word(), "MAX");
        assert!(!run(|s| s.max_ns = 1_300_000, CALM).failed());
        assert!(
            !run(
                |s| {
                    s.max_ns = 2_000_000;
                    s.samples = 19;
                },
                CALM
            )
            .failed()
        );
    }

    #[test]
    fn budget_applies_without_baseline() {
        let out = compare(&stats(), None, 100_000, CALM);
        assert_eq!(out.word(), "OVER BUDGET");
        assert_eq!(compare(&stats(), None, BUDGET, CALM).word(), "new");
    }

    #[test]
    fn allocs_need_percent_and_floor() {
        assert!(!run(|s| s.allocs = 101, CALM).failed());
        assert!(!run(|s| s.allocs = 102, CALM).failed());
        assert_eq!(run(|s| s.allocs = 103, CALM).word(), "ALLOCS");
        // zero base: more than 2 allocations is a failure.
        let mut base = stats();
        base.allocs = 0;
        let mut now = stats();
        now.allocs = 2;
        assert!(!compare(&now, Some(&base), BUDGET, CALM).failed());
        now.allocs = 3;
        assert!(compare(&now, Some(&base), BUDGET, CALM).failed());
    }

    #[test]
    fn instructions_need_both_nonzero() {
        assert_eq!(run(|s| s.instructions = 1_200_000, CALM).word(), "INSTR");
        assert!(!run(|s| s.instructions = 1_100_000, CALM).failed());
        assert!(!run(|s| s.instructions = 0, CALM).failed());
    }

    #[test]
    fn missing_counters_skip_comparisons() {
        let env = Env {
            counting: false,
            instructions: false,
            loaded: false,
        };
        let out = run(
            |s| {
                s.allocs = 5000;
                s.instructions = 9_000_000;
            },
            env,
        );
        assert!(!out.failed());
    }

    #[test]
    fn load_turns_timing_failures_into_warnings() {
        let env = Env {
            loaded: true,
            ..CALM
        };
        let out = run(
            |s| {
                s.p95_ns = 400_000;
                s.max_ns = 5_000_000;
            },
            env,
        );
        assert!(!out.failed());
        assert_eq!(out.word(), "warn:slower,warn:max");
        // counts and budget still fail under load.
        assert!(run(|s| s.allocs = 500, env).failed());
        assert!(compare(&stats(), None, 1, env).failed());
    }

    #[test]
    fn change_is_relative_to_baseline() {
        assert_eq!(percent_change(150, 100), Some(50.0));
        assert_eq!(percent_change(50, 100), Some(-50.0));
        assert_eq!(percent_change(5, 0), None);
    }
}
