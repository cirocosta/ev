# iOS work grouping

This page specifies the reference projection in EvKit and EvMobile. It describes work membership separately from the text drawn on a disclosure.

## 1. Fold journal events into feed items

[`Transcript`](../../apps/ios/EvKit/Sources/EvKit/Transcript.swift) folds events in sequence. An assistant response is a message event, not a turn or an inferred sentence. A response can contain prose, calls, both, or neither. A tool result updates the original call; it does not insert another item at the result position.

For each assistant response:

1. Trim the text for classification and labeling. Append nonempty prose with its original text. Only nonempty, uninterrupted `phase: "commentary"` is eligible as the response's own progress note.
2. Take and clear the prior pending note. If the new response has eligible commentary and at least one call other than `ask` and `ask_async`, attach its own note to those calls. If it has eligible commentary and no calls at all, retain its note as pending. If it contains only question calls, leave the note as prose and do not retain it.
3. Otherwise, if there is a prior pending note and this response has a non-question call, attach the prior note to this response's calls. If not, leave the prior note as prose. Even an empty response can consume the pending slot.
4. Exclude `ask` and `ask_async` from the tool items. The corresponding question items present them. Set each remaining call's preamble to the attached label, and mark only the first such call as the lead. `plan`, shell reports, screenshots, and subagent calls have no preamble exclusion. An update of a `plan` checklist also updates separate checklist state.

Turn starts and user messages clear the pending slot. Reasoning does not consume it. iOS decodes `reasoning` events and presents each as thinking if it has a readable feed summary or lasts at least three seconds. It does not decode the `thinking` delta and end events that Desk uses. Approval events update the referenced tool in place (or create a placeholder if not found). Decisions can make that tool eligible to rejoin a run.

## 2. Form maximal work runs

[`Transcript.blocks`](../../apps/ios/EvKit/Sources/EvKit/ToolPresentation.swift#L271) walks the current feed items. It holds two ordered lists: the current work run and pending thinking/attached commentary.

- Append thinking and attached commentary to pending. Neither breaks a run merely by arriving.
- On a tool that does not await approval, append all pending items to the run, empty pending, and append the tool. Different responses can join the same run.
- On a tool that awaits approval, flush at a boundary, then emit the tool separately. On any other item (ordinary prose, user input, question, and other non-work items), flush at a boundary, then emit the item separately. Also flush at end of input.
- To flush at a boundary, walk pending in order. Add thinking to the run. For each pending commentary item, flush the accumulated run first and emit the note on its own; it stays marked as a preamble only if its trimmed text equals the approval card's intent. Then flush the remainder. Empty runs emit nothing.

A nonempty run emits one work block: even one call or one retained thought qualifies. The block key is the first item's ID, prefixed with `tools-` if that item is a tool. A queued-input boundary can separate a note from a later call it labels; the note remains visible at the boundary even if the later call keeps its preamble. This is why binding a label and forming a work block are separate steps.

## 3. Pick the title, then draw

[`ToolRows.swift`](../../apps/ios/EvMobile/SessionDetail/ToolRows.swift) uses a single intent when the first call leads a preamble and every later call has that same label without leading another preamble. Equal text on two independently led requests does not qualify. Expanded rows show attached notes, thinking, and calls in order; the title does not repeat an attached note while expanded. Otherwise the collapsed title can use a cached or generated tool digest if available, or an action tally. A run with no calls uses `Reasoning` as its tally. Failure indicators are separate from title selection. [`FeedLines`](../../apps/ios/EvMobile/SessionDetail/FeedLines.swift) suppresses standalone rows still marked as preambles, including notes whose text the approval card presents.

The live `Thinking` / `Waiting for <model>` indicator near the composer is not a recorded thinking item or a work boundary. The [Desk specification](activity-grouping.md) lists the cross-client contract and differences.
