# Group edits with tool activity

## Goal

Use the existing chronological tool-call run for edits as well as commands
and reads. A collapsed run shows call counts, an explicit failure count,
and aggregate added/removed lines. Opening it preserves the original call
sequence and lets each edit reveal its diff. No event or backend changes.

## Approach

- Let diff-bearing tools join the existing runs (two or more calls).
  Preserve existing boundaries for messages, approvals, questions, child
  delegations, memory writes, attachments, and structured failed tests.
- Build diff rows for nested calls just as for standalone edits. Preserve
  existing per-call diff folding and path-based defaults, and the existing
  child-call behavior (child diffs stay inline and opt-in). Carry nested
  placement on diff rows so their boxes align with their call headers.
  Reuse run expansion/reveal and cache invalidation; fix inspector jumps
  to explicitly open outside-workspace diffs too.
- Count edit/write calls as edits, not distinct files: repeat edits are
  separate chronological calls. Keep aggregate line counts from results.
- Add an explicit failed-call count to the collapsed run, including earlier
  failures followed by success, without changing the run's current status
  rules. Derive this from rendered call status, not transport errors alone;
  cache completed-call failure flags with the existing presentation caches
  so legacy shell output is not reparsed on each frame.
  Show failures and line totals during streaming too, while retaining the
  latest-call preview. Completed runs show the full activity tally.
- Regression tests first: mixed and edit-only runs, result arrival,
  expanded nested diffs/folding/reveal, boundary exclusions, counts and
  earlier failures. Keep standalone edit behavior unchanged.

## Verification

Run targeted regression tests before and after the fix, `make fmt check
test`, `make view-check view-test`, and `make view-perf`. Obtain a fresh
review of the diff. Install to private `/tmp` scratch binaries and run with
private EV_STATE/EV_HOME; exercise live grouping and expansion where
possible. Verify scratch API access remotely without changing shared
servers. Record any environmental verification limits in the PR alongside
the performance table.

## Review and verification outcomes

- Cached completed-call failure flags after review caught repeated parsing
  of historical shell output. Added streaming/replay and child click tests.
- Kept nested diff code lines at the standalone 20px height; a native
  regression first demonstrated the accidental 22px nested height.
- Opened edit runs explicitly in the expanded-diff benchmarks and asserted
  all 9,600 fixture diff rows remain visible.
- Go formatting, lint, and race tests passed. Rust formatting, clippy, and
  workspace tests passed (954 viewer tests, one ignored); used UTC for an
  unrelated notification fixture that crosses local midnight.
- Scratch installation and native collapsed/expanded inspection passed.
  Private local and xps-forwarded API replays matched all 18 fixture events;
  viewer file/live dumps matched. No shared binaries or servers changed.
- Recorded only allocation/instruction counts for eight intentionally
  changed rendering workloads; no timing baselines or budgets changed.
  The full 138-case run had one sidebar first-frame timing outlier; its
  isolated ten-round rerun passed at 9.004ms p95 versus 8.961ms baseline.
