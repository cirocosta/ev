# Request ledger and baseline evidence

This ledger reconciles the current conversation, retained earlier request
summary, preserved feed audit/capture records, current source and independent
read-only audits. It is not a claim that every historical tool invocation was
re-executed. "Done" names delivered behavior; limited checks stay limited.

Baseline: `ee7bf2459cefff2b5f9cf89fdfd1ad29dc021a54`, `main`.
The six composer/feed commits were pushed after the user's explicit approval,
with remote `main` verified at `62e23463`. Another session then committed and
pushed `ee7bf245`, the Question sidebar change. No new Plan fix was pushed.

## Explicit decisions and execution constraints

- Human filesystem access: the EVServe OS account's whole filesystem, subject to OS permissions.
- Human saves: immediate, including while an agent session runs; no session claim or stop.
- Delete: confirmed permanent deletion. Keep it simple; do not build trash.
- `ev view <file>`: editor open; explorer starts at invocation cwd, not necessarily the file's parent.
- Session and file can be open side by side, including a session's own file.
- All tests and native captures run on this Mac. Use local loopback servers to simulate fleet routing.
- Small focused `git ci` commits, with signing/sign-off and assistance attribution.
- Push and PR publication need their own scoped approval. Earlier push approval covered earlier commits.
- Stay current with main and integrate often: fetch before bounded batches/delivery, inspect overlaps, preserve work, and refresh affected evidence after integration.
- One writer per checkout; independent review can be read-only in a stable checkout.
- Keep user edits and in-progress work; no forced tail following or automatic remote effects.

## Delivered foundations

| ID   | Request / mechanism                                                       | Delivered evidence                                                           | Remaining qualification                                                        |
| ---- | ------------------------------------------------------------------------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------ |
| R-01 | Preserve paused narration when child terminal output grows                | `19970522`; later anchor/activity commits `fcb37872`, `91557cd2`, `b7e47383` | Revalidate anchors after new rendering/layout work                             |
| R-02 | Unified tool/thinking disclosure without false active previews            | `bba8b618`, `5ac7d2b0`, `69f66911`, `fe2fdd11`                               | Consistent geometry and Markdown thinking remain                               |
| R-03 | Plan steps visibly nested under plan title                                | `04e6904c`                                                                   | Preserve as a positive alignment reference                                     |
| R-04 | Full-width composer input; mode indicators in footer                      | `16be3ef7`                                                                   | Preserve attachments, model/effort and actual fork cancel behavior             |
| R-05 | Distinct teal Goal accent                                                 | `46c32a08`                                                                   | Do not apply this color to unrelated metadata                                  |
| R-06 | Typed `/fork`, `/plan`, `/goal` preview without changing command dispatch | `16be3ef7`; 86 composer and 3 theme tests recorded                           | Exact leading commands only; actual fork text is literal                       |
| R-07 | Preserve two-step Fork Send                                               | Explicit user decision; `16be3ef7`                                           | First send opens editable fork; second creates it                              |
| R-08 | `Agent <short id> to <task...>`; ID alone linked                          | `94c01714`                                                                   | Neutral task; exact tooltip; real width-aware ellipsis and keyboard navigation |
| R-09 | Read metadata reports actual returned lines                               | `a9672ffe`                                                                   | Partial, single-line, empty and past-EOF cases recorded                        |
| R-10 | Correct plurals, duplicate tally removal, truthful memory outcomes        | `a9672ffe`                                                                   | Preserve mixed successful/unfinished/failed inventory                          |
| R-11 | Distinguish failed tests from failed calls; danger color                  | `a9672ffe`                                                                   | Preserve semantic failure color while normalizing type/spacing                 |
| R-12 | Repeatable production-surface offline gallery                             | `4c9b7efc`                                                                   | Gallery coverage is not the full required matrix                               |
| R-13 | Question sidebar label blue, no redundant Question dot                    | `ee7bf245`, separate session                                                 | Different from the original unread/New result request                          |

## Remaining feed and sidebar requirements

| ID   | Requirement                                                                    | Current state                                                          | Completion gate                                                                 |
| ---- | ------------------------------------------------------------------------------ | ---------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| R-14 | Methodical independent feed exploration, not screenshot-by-screenshot reaction | Source/native audit and 15 exploratory captures exist                  | Full fixture/state inventory and finding disposition                            |
| R-15 | Shared peer disclosure, mark and title columns                                 | H1/H2 findings remain                                                  | Geometry tests for tools, thinking, groups and lifecycle transitions            |
| R-16 | Stable completed-edit header and owner-relative details                        | H3 remains                                                             | Pending/completed diff disclosure does not jump                                 |
| R-17 | Correct child prose versus child activity nesting                              | H4 remains                                                             | Explicit 20-point ownership offsets and bounded right edge                      |
| R-18 | Consistent role-based font sizes and readable metadata                         | T1/T2 and contrast findings remain                                     | No progressive fading; narrative/detail/code roles verified natively            |
| R-19 | Blue sparingly: navigation, not local expand/raw controls                      | C3 remains                                                             | Audit every local disclosure; preserve deliberate Question/mode exceptions      |
| R-20 | Coherent rails, backgrounds and evidence surfaces                              | B1/B2 remain                                                           | Native filled/unfilled raw-evidence A/B, then one role policy                   |
| R-21 | Render visible thinking as Markdown                                            | T3 unimplemented                                                       | Safe blocks, content-aware cache, exact source copy, selection and growth tests |
| R-22 | Preserve folding and paused-reader position                                    | Existing mechanism, must remain                                        | Append/end/reflow, parent/child and one-shot Jump to latest regressions         |
| R-23 | Diagnose blank gap after editing a split-pane question answer                  | Not reproduced; `62e23463` is characterization only                    | Actual split/cached/natural scheduling/dictation transitions, no masking fix    |
| R-24 | Remove unread blue dot but keep its empty slot                                 | Original request still needs implementation/disposition                | Hidden-descendant aggregation and row alignment preserved                       |
| R-25 | Make "New result" attention-blue, not orange                                   | Still `theme::accent()` in `root/rows.rs:491`                          | Use `theme::attention()` independently of Question behavior                     |
| R-26 | Native before/after evidence suitable for eventual PR                          | Three matched light pairs; exploratory set retained                    | Wide/narrow + light/dark + state matrix and pinned binary/source provenance     |
| R-27 | Complete relevant local checks and independent review                          | Focused checks/reviews and strict viewer Clippy pass after integration | Rerun incomplete gate; no claim of full workspace or remote pass                |

## Document availability and editing requirements

| ID   | Requirement                                                        | Current state                                               | Completion gate                                                       |
| ---- | ------------------------------------------------------------------ | ----------------------------------------------------------- | --------------------------------------------------------------------- |
| R-28 | Do not present a reserved Plan destination as an existing document | Local fix `830208fa`; integration `3278ec3d`                | Owning-server read gates link; native layout remains unverified       |
| R-29 | `/plan off` must not falsely promise an available draft            | Neutral notice regression passes                            | Existing draft opening after exit remains covered                     |
| R-30 | Missing draft differs from unreachable/denied check                | Derived availability/recheck implemented                    | No render I/O; native narrow states remain unverified                 |
| R-31 | Preserve Plan lifecycle and context                                | Protocol path retention unchanged                           | No empty file creation or path clearing added                         |
| R-32 | Finish current failing regression work                             | Both original regressions pass; independent review resolved | Committed locally, not pushed; held-response concurrency case remains |
| R-33 | Editing a skill must not imply a save that is forbidden until idle | Reproduced policy via source and screenshot 409             | Immediate versioned human save; truthful capabilities and reasons     |
| R-34 | File buffers need durable recovery, not just "Copy the draft"      | Current retention is process-local                          | Exact draft/baseline/origin recovery after restart, no auto-save      |

## Filesystem API, explorer and workspace requirements

| ID   | Requirement                                                                | Current state                                           | Completion gate                                                          |
| ---- | -------------------------------------------------------------------------- | ------------------------------------------------------- | ------------------------------------------------------------------------ |
| R-35 | EVServe manages fleet files consistently, including files outside sessions | Current routes are session/skill bound                  | Machine-scoped filesystem authority; no local-only write bypass          |
| R-36 | Advertise real operations, permissions, limits and blockers                | No filesystem capability set today                      | Old/new server negotiation; mutation-time revalidation                   |
| R-37 | Preserve versions, conflicts, durable outcome evidence and retry safety    | Existing text saves have versions and `saved_uncertain` | Independent operation identity/status and fault tests                    |
| R-38 | File explorer becomes a manager, not only a browser                        | No create/rename/delete workflow in inspected flow      | Full operation matrix, dirty-buffer reconciliation and confirmation      |
| R-39 | Independent file tabs/surfaces                                             | One file buffer currently belongs to `SessionView`      | File identity and lifecycle independent of a fake/real AI session        |
| R-40 | Session and its file side by side                                          | Workbench mounts sessions by one session key            | Tagged file/session mounts, focus, resize, close and restore             |
| R-41 | `ev view <file>` opens editor with explorer at launch cwd                  | CLI currently rejects non-directories                   | Explicit launch intent; no AI session creation for file launch           |
| R-42 | Preserve directory and session-open CLI compatibility                      | Existing `ev view DIR [--resume ID]`                    | `--`, spaces, outside-cwd files, remote paths, symlinks, missing targets |
| R-43 | Complete fleet file operations as phased functionality                     | Broad user request, not existing API behavior           | Matrix below; no silently missing or emulated capabilities               |

The following are derived coverage requirements for "full functionality," not
claims that the user named every endpoint: stat/list/read/create/replace/patch,
mkdir, rename/move/copy, permanent delete, filename/content search, complete
pagination, binary/large-file transfer, change invalidation, links and ordinary
permissions/metadata. Privileged ownership changes require OS authority and an
explicit supported capability; raw devices and a complete POSIX syscall API are
not part of this editor/file-manager plan.

## Current evidence and limits

- Before the fix, 7 selected planning tests produced 5 passes and 2 intended
  failures, proving the false link/notice. At integrated `3278ec3d`, planning 12,
  file 61, composing 12, pane 15 and composer/fork 28 selected tests pass.
  The cached-composer regression also has a one-line causal red/green check.
  Coalescing covers queued/in-flight tasks, not a genuinely held HTTP response.
- Earlier protocol planning tests: 6 passed. Earlier viewer planning tests: 6 passed.
  Those did not cover a missing draft.
- Earlier feed checks recorded 33 `feed_`, 71 tool, final 55 card, 10 readability,
  10 subagent, 2 gallery and 1 split-question characterization passes. These are
  not a fresh combined test result for future implementation revisions.
- Earlier capture manifests under `.agi.local/feed-style-review/` remain local
  evidence. Their "no push" wording describes capture time; the later approved
  push does not make that earlier statement a current status report.
- Disk exhaustion initially blocked strict Clippy; no caches were deleted here.
  After main integration, strict `ev-view --all-targets --all-features` Clippy,
  formatting and crate-boundary checks pass. This is not a full workspace gate.
- Identity foundation `2420360a`: 496 protocol/client/server tests passed, 5
  ignored. One unchanged process-metrics test stalled in combined and isolated
  runs; both stopped, then the final suite passed with that exact test skipped.
  No baseline execution proves the stall pre-existing. Strict package Clippy
  passes; no Linux/live-account-provider or post-rename fault injection proof.
  Plan tests pass again after the identity change. No filesystem API is enabled.
- Related work in other sessions, such as timeline corrections, is coordination
  context, not silently added implementation scope or authorization here.
