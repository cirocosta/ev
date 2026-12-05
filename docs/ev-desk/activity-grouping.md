# Desk work grouping and iOS parity

The [iOS projection](ios-work-grouping.md) is the reference for which recorded activities belong together. Desk does not need to draw the same rows to belong to the same work run. For example, it can render a shell launch and its polls on one process surface. That cannot make the poll's commentary split the work run.

## Before this change

`ev-live` classified the rows a call produced. An absorbed shell report had no row; a first plan checklist was a standalone boundary; later plan updates had no row. The commentary lookahead required a visible tool row. A note for a consumed poll or a plan-only request therefore stayed ordinary prose, which split the run. A synthetic transcript with a search and a command could agree with iOS while a real long turn still split in several places.

## Desk algorithm

1. The protocol fold preserves recorded commentary and the sequence of each call's assistant response. A nonempty, uninterrupted commentary item looks at its own response's calls, or the next assistant response if it has no calls. Attach one note to one response, not to each later response in the same run. A response can consume the candidate even if it has no rows. This lookup allows intervening reasoning but stops at ordinary prose or another non-work item. Resolve the attachment from call membership rather than row visibility. `ask` and `ask_async` do not count. A mixed response can attach its note to the other calls if no standalone row interrupts them.
2. In `ev-live`, a work run holds consecutive eligible calls, retained thinking, and attached commentary. A new attached note does not start a new run. Treat a shell report and a `plan` call as work whether or not they render a dedicated row. Keep a single merged process surface and one updated checklist. A question or approval card, an unrepresented question-call failure, a memory recall row, a `session_send` call, other session notes, user messages, and ordinary assistant prose end the run. Diffs, test results, and child-session links belong to their tool row and never count as separate work items.
3. Derive groups before publishing the immutable row snapshot. A live append which resolves a preceding pending note replays the affected suffix. Preserve row IDs and the existing disclosure's ID when extending a run. An item update that changes classification can rederive the affected turn. For example, a late `ask` card can replace an already visible failure and restore the commentary group. An ordinary result updates its contribution and the group head without walking the group's items. A later checklist call can still rederive the turn to refresh its first plan row. Desk's frame code selects the already-derived title and paints rows. It does not infer grouping from tool output or prose.
4. In Compact mode, display one collapsed disclosure for a multi-item run or a note with its call. Do not draw an empty disclosure if all members have no rows. Use the note's title only when it covers every counted call. Otherwise use the tally. Expanded displays notes in order and the Desk-native tool, process, or plan rows. A note does not add to the call count. Preserve failure, running, and change status separately from the title.

## Comparing the clients

| Case | iOS | Desk |
| --- | --- | --- |
| Poll or plan request inside contiguous work | Counts the recorded call and its note in the same run. | Same membership; Desk can render merged shell output and the latest checklist instead of every tool row. |
| Several notes or uncovered calls | Tally or available tool digest. | Tally; no digest generation. |
| A single unlabelled call or thought | One work block. | Can render the item directly without a second disclosure. |
| Identity, wording, and timing | Keyed to first feed item; names counts in phone style. | Keyed to first work item; retains Desk's title limits, time, failure and change indicators. |
| Native decision and session items | Pending approval can split at the original call and rejoin after decision. A queued input has its own feed position. `session_send` is ordinary tool work. | A separate approval row splits the run at the recorded approval event, even after a decision. Desk places delivered input according to its transcript. `session_send` and question failures without cards have standalone rows. |
| A pending note followed by prose and calls in the same response | The calls can keep the note's label even though ordinary prose separates the note from the work block. | The prose stops the attachment lookup; the note remains standalone. |
| Recorded reasoning | Uses `reasoning` event summaries and timing. Does not decode `thinking` events. | Uses `thinking` delta and end events. The same journal can therefore produce different thought counts and disclosures. |
| Extra trace detail | Does not project nested codemode records as ordinary tool rows. | Keeps separate rows for nested operations and merged process details. This can change counting and titles. |

Live Thinking / Waiting near the composer is separate. This specification does not change that indicator or add inline child-session previews.

## Regression oracle

Both clients read [`work-group-parity.jsonl`](../../crates/ev-protocol/tests/fixtures/grouping/work-group-parity.jsonl). After one user input, the fixture records a shell start, a merged poll, a plan, and a read, with four notes and a final answer. The oracle is **one run** with those four calls, all four notes in order, no single intent, and the final answer outside. iOS pins original item IDs. Desk pins its work count, note text and depth, checks the surviving disclosure ID after every event, and compares final rows and bodies across event-by-event append and batch replay. A render comparison should use this same journal, not a separate search-and-shell example. The fixture reconstructs the failure pattern; it is not a copy of the live screenshot's journal.
