# Desk work grouping and iOS parity

The iOS projection below is the reference for which recorded activities belong together. Desk does not need to draw the same rows to belong to the same work run. For example, it can render a shell launch and its polls on one process surface. That cannot make the poll's commentary split the work run.

## Before this change

`ev-live` classified the rows a call produced. An absorbed shell report had no row; a first plan checklist was a standalone boundary; later plan updates had no row. The commentary lookahead required a visible tool row. A note for a consumed poll or a plan-only request therefore stayed ordinary prose, which split the run. A synthetic transcript with a search and a command could agree with iOS while a real long turn still split in several places.

## iOS projection

The EvKit and EvMobile projection separates work membership from the text drawn on a disclosure.

### Fold journal events into feed items

[`Transcript`](../../apps/ios/EvKit/Sources/EvKit/Transcript.swift) folds events in sequence. An assistant response is a message event, not a turn or an inferred sentence. A response can contain prose, calls, both, or neither. A tool result updates the original call; it does not insert another item at the result position.

For each assistant response:

1. Trim the text for classification and labeling. Append nonempty prose with its original text. Only nonempty, uninterrupted `phase: "commentary"` is eligible as the response's own progress note.
2. Take and clear the prior pending note. If the new response has eligible commentary and at least one call other than `ask` and `ask_async`, attach its own note to those calls. If it has eligible commentary and no calls at all, retain its note as pending. If it contains only question calls, leave the note as prose and do not retain it.
3. Otherwise, if there is a prior pending note and this response has a non-question call, attach the prior note to this response's calls. If not, leave the prior note as prose. Even an empty response can consume the pending slot.
4. Exclude `ask` and `ask_async` from the tool items. The corresponding question items present them. Set each remaining call's preamble to the attached label, and mark only the first such call as the lead. `plan`, shell reports, screenshots, and subagent calls have no preamble exclusion. An update of a `plan` checklist also updates separate checklist state.

Turn starts and user messages clear the pending slot. Reasoning does not consume it. iOS decodes `reasoning` events and presents each as thinking if it has a readable feed summary or lasts at least three seconds. It does not decode the `thinking` delta and end events that Desk uses. Approval events update the referenced tool in place (or create a placeholder if not found). Decisions can make that tool eligible to rejoin a run.

### Form maximal work runs

[`Transcript.blocks`](../../apps/ios/EvKit/Sources/EvKit/ToolPresentation.swift#L271) walks the current feed items. It holds two ordered lists: the current work run and pending thinking/attached commentary.

- Append thinking and attached commentary to pending. Neither breaks a run merely by arriving.
- On a tool that does not await approval, append all pending items to the run, empty pending, and append the tool. Different responses can join the same run.
- On a tool that awaits approval, flush at a boundary, then emit the tool separately. On any other item (ordinary prose, user input, question, and other non-work items), flush at a boundary, then emit the item separately. Also flush at end of input.
- To flush at a boundary, walk pending in order. Add thinking to the run. For each pending commentary item, flush the accumulated run first and emit the note on its own; it stays marked as a preamble only if its trimmed text equals the approval card's intent. Then flush the remainder. Empty runs emit nothing.

A nonempty run emits one work block: even one call or one retained thought qualifies. The block key is the first item's ID, prefixed with `tools-` if that item is a tool. A queued-input boundary can separate a note from a later call it labels; the note remains visible at the boundary even if the later call keeps its preamble. This is why binding a label and forming a work block are separate steps.

### Pick the title, then draw

[`ToolRows.swift`](../../apps/ios/EvMobile/SessionDetail/ToolRows.swift) uses a single intent when the first call leads a preamble and every later call has that same label without leading another preamble. Equal text on two independently led requests does not qualify. Expanded rows show attached notes, thinking, and calls in order; the title does not repeat an attached note while expanded. Otherwise the collapsed title can use a cached or generated tool digest if available, or an action tally. A run with no calls uses `Reasoning` as its tally. Failure indicators are separate from title selection. [`FeedLines`](../../apps/ios/EvMobile/SessionDetail/FeedLines.swift) suppresses standalone rows still marked as preambles, including notes whose text the approval card presents.

The live `Thinking` / `Waiting for <model>` indicator near the composer is not a recorded thinking item or a work boundary.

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
