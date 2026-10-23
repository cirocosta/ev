# Dogfood UX fixes

## Scope and constraints

Address issues #413–#421 and #423 on an isolated agi workspace from origin/main 724710b. Use small commits, standard library/existing types, existing event fold, and no schema or ownership changes. Preserve current list defaults and compact dump output. Do not touch the original staged/conflicted checkout or replace installed ev binaries.

## Changes

1. Integrate the already reproduced and independently reviewed negative-shell-yield and CLI positional-validation fixes (#419, #418). Retain regression tests; rerun them on this base.
2. Integrate the reviewed Tokyo docs prerequisites and test-only goal-event synchronization fix (#421, #423). Fold through the observed event under the existing lock; no production state changes.
3. Add explicit session-list selection (#413): status selection and a top-level-only option, applied consistently after remote/project selection and before rendering. Keep all-history default for compatibility. Validate values before connecting. Document examples and test child/status/project combinations and empty results.
4. Align names (#414) with existing explicit > generated > initial-prompt policy: reuse Rust SessionInfo::display_title for machine rows/activity; apply equivalent policy in Go CLI. No event or stored-title mutation.
5. Add an opt-in full transcript text dump (#415), preserving visible multiline user/assistant/tool text without changing compact output or exposing private reasoning. Support file and --live sources, give help/error usage, and test ordering, failure flags, long Unicode/multiline output and private omissions.
6. Show discovered running-server build in CLI machines and machine detail (#416), including unknown/disconnected fallback; do not confuse executable version with server build. Reuse existing discovery info and do not add network calls to render owners.
7. Clarify the viewer's retained-control wording (#417) without changing control semantics or tracking new presence state. Keep atomic claim-and-send behavior.
8. Focus command help and print parser errors once (#420), preserving help success and usage exit 2, including help without connection. Start with sessions/projects/machines; preserve other command semantics and pipe output.

## Reviewed contracts

Independent design review established these contracts. Session status selection accepts a comma-separated list of literal existing statuses; `--top-level` is independent, and defaults/ordering stay unchanged. Invalid selection fails before connection, and all listing paths use the same predicate. Parser output has one owner and preserves help/usage/operational exit distinctions. Full dump exports the existing folded visible transcript, not raw events or recalled memory contents, and is not a secret redactor or binary attachment export. Names preserve the existing Rust helper's explicit-empty-title fallback. Machine build freshness travels through the existing asynchronous info/health response, including info responses without host metadata; offline cached metadata must be identified as last-known. No presence/ownership semantics change.

## Verification and review

- Reproduce new defects with regression tests before fixes. Reviewed patches retain previous red/green evidence and receive targeted reruns.
- Run verbose targeted Go and Rust tests, make fmt check test, make view-check view-test and view-perf. Put performance table in PR; do not rewrite baseline to hide regressions.
- Disk is constrained on Mac: inspect/reuse an idle compatible Cargo target if available, never run concurrent Cargo workflows on the same target. Use xps for self-contained Linux verification with its own checkout/state; native Mac tests remain necessary.
- Scratch install with private EV_STATE/EV_HOME, real local and remote sessions. Verify selected CLI output, full export, labels/build metadata and native control presentation where feasible. No production server upgrades in this task.
- Independent design critique before implementation and final adversarial review after; fix findings, rerun affected checks, then push and create a PR closing only fully covered issues. Report any remaining verification limitations honestly.
