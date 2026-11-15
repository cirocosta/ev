# Parity: planning, goals and forks

Plan mode, goals that implement a plan, the mode separators in the feed,
and forks. How to read the columns is in [Parity](parity.md). Paths are
relative to `crates/`.

What exists: the row model draws notes for mode changes, forks, mail and
compaction (`ev-live/src/row/entries.rs`), and the fork-intent record is
written and read (`ev-desk/src/record/small.rs`). Nothing sends a plan,
goal or fork request: `ev-live` commands are submit, decide, answer,
interrupt and claim. The Plan line, the Goal section, Fork mode and the
Recovery Drafts panel do not exist. The server rules (limits, refusals)
are unchanged; each row below is about the viewer showing them.

## Plan mode and goals

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| `/plan on` or `/plan` turns Plan mode on and the viewer says `Plan mode is on. Send a prompt to create or revise the draft; entering mode does not create a file.` | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | |
| The draft is a file at `.ev.local/plans/<session-id>.md`; turning the mode on creates no file and starts no turn | [Planning: How it works](../ev-view/planning.md#how-it-works) | Missing | None | None | Server and model behavior |
| The model calls `present_plan` to mark the saved revision ready; presenting is not approval | [Planning: How it works](../ev-view/planning.md#how-it-works) | Missing | None | None | |
| The Plan line starts with a state: Plan mode, Plan ready, Plan draft not created yet, Plan draft check failed, Plan | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | |
| "Plan changed; review and present it again" shows after the path when the file changed after presenting | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | |
| The Plan line shows the draft's path once it exists; a click opens it in the editor | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | Needs the file editor |
| A plan stops being ready on a new message, a draft save through the viewer, a mode switch, or a failed or interrupted turn | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | |
| The viewer does not watch the file; the refresh icon "Recheck plan" rereads it | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | |
| `/plan off` leaves Plan mode; the draft file stays | [Planning: Draft and review](../ev-view/planning.md#draft-and-review) | Missing | None | None | |
| Turning the mode on or off, or implementing, needs an idle open session: `Plan mode requires an idle, open session; stop or finish pending work first` | [Planning: Before you start](../ev-view/planning.md#before-you-start) | Missing | None | None | |
| While a goal works: `Pause or clear the goal before changing Plan mode`; a goal cannot start or resume while Plan mode is on | [Planning: Before you start](../ev-view/planning.md#before-you-start) | Missing | None | None | |
| `present_plan` is unavailable in a pod session or with a `claude` adapter provider | [Planning: Before you start](../ev-view/planning.md#before-you-start) | Missing | None | None | |
| Implementing needs the judge; without it the server answers `plan implementation needs a completion auditor; enable the Decisions role...` | [Planning: Before you start](../ev-view/planning.md#before-you-start) | Missing | None | None | |
| "Implement until verified" or `/plan implement` refuses while the field holds text, or attachments, review comments, a fork draft, an unsaved file or a pending send exist | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | |
| Acceptance is one step: the viewer sends the exact version and text; if the file changed the server answers `saved plan changed; reload, review and present it again` | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | `Submit` has no plan-implementation field |
| A presented plan is nonempty UTF-8 of at most 256 KiB; an implemented plan at most 16 KiB (`plan implementation requires a plan of at most 16 KiB; shorten and present it again`) | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | |
| The turn budget is 8 by default and 100 at most; the full plan text becomes the objective | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | |
| A paused goal blocks acceptance: `clear the paused goal before goal-backed implementation` | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | |
| Editing the draft after acceptance does not change the goal | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | |
| With no reply the Plan line shows "Retry implementation", which resends the same request; a definite refusal clears the retry | [Planning: Implement the plan](../ev-view/planning.md#implement-the-plan) | Missing | None | None | |
| Judge verdicts: Verified; not done with turns left queues another turn; not done with none left pauses with `Used its N turns`; uncertain or unavailable pauses | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| A goal also pauses on `The turn was stopped`, `The turn failed: ...`, `The server restarted; inspect the current state before resuming`, and when the hourly budget is spent | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| The inspector's Goal section shows Working, Jev is checking, Paused or Verified, "Turn N of M", and the full objective as Markdown | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| Active goals offer Pause and Edit; paused goals Resume and Edit; Resume does not reset turns used; Clear is available for verified, active and paused goals | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| Edit puts `/goal edit OBJECTIVE` in an empty composer and leaves an existing draft intact | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| The Plan section opens the available draft even after Plan mode ends, and offers "Recheck" when it is unavailable | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| Verdicts stay below the turns they judged; the composer keeps its goal color when the inspector is hidden | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |
| The viewer has no control for the turn budget | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | Same limit in the new design; nothing to build |
| `/goal <objective>` starts a goal without Plan mode | [Planning: While the goal runs](../ev-view/planning.md#while-the-goal-runs) | Missing | None | None | |

## Mode separators in the feed

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Each mode change draws a thin separator: Plan mode on or off, a plan accepted, a goal started, replaced, paused, resumed, verified or cleared | [Planning: Mode changes in the feed](../ev-view/planning.md#mode-changes-in-the-feed) | Model only (`NoteKind::Mode`) | data: `ev-live/src/row/entries/tests.rs` `every_note_has_a_row_with_the_products_words` | None | No separator is drawn |
| A separator comes from a recorded event, so it survives a reconnect or replay | [Planning: Mode changes in the feed](../ev-view/planning.md#mode-changes-in-the-feed) | Model only | None | None | The note is a journal event; no test replays one |
| Accepting a plan draws one separator, not two | [Planning: Mode changes in the feed](../ev-view/planning.md#mode-changes-in-the-feed) | Model only | None | None | One note reads "Plan accepted - Goal started" |
| A goal edit, a state set again, and a verdict that queues another turn draw none | [Planning: Mode changes in the feed](../ev-view/planning.md#mode-changes-in-the-feed) | Model only | None | None | |
| A separator is not a button or a model message; it shows beside folded calls and is left out of copied answer text | [Planning: Mode changes in the feed](../ev-view/planning.md#mode-changes-in-the-feed) | Missing | None | None | |
| Review comments made before separators existed keep their targets; a fork shows no separators for the source's goal events | [Planning: Mode changes in the feed](../ev-view/planning.md#mode-changes-in-the-feed) | Missing | None | None | |

## Forks

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The fork icon on a message or answer ("Fork from here: a new conversation through this message. Files stay shared.") creates an idle fork: no message, no turn | [Forks: From a message](../ev-view/forks.md#from-a-message) | Missing | None | None | |
| Tool calls and messages inside a child session's steps have no fork control | [Forks: Create a fork](../ev-view/forks.md#create-a-fork) | Missing | None | None | |
| A fork copies the conversation, not the files; both sessions share the working directory | [Forks](../ev-view/forks.md) | Missing | None | None | Server behavior; the warning must stay |
| The fork's title starts "Fork of" and the origin's title; later renames do not propagate | [Forks: What is copied and what is shared](../ev-view/forks.md#what-is-copied-and-what-is-shared) | Missing | None | None | |
| A fork has no parent and no children; goal and Plan state, notes and voice records are not copied | [Forks: What is copied and what is shared](../ev-view/forks.md#what-is-copied-and-what-is-shared) | Missing | None | None | Server behavior |
| Work cut mid-way closes in the copy only: a call with no result fails with `Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.`; an open turn is `interrupted`; queued inputs are dropped | [Forks: What is copied and what is shared](../ev-view/forks.md#what-is-copied-and-what-is-shared) | Model only (`NoteRow`, `ToolState::Interrupted`) | None | None | The copy is built by the server |
| `/fork [prompt]` enters Fork mode; the fork point is the last message at that moment; the placeholder reads "Optional first prompt for the fork" | [Forks: With a first prompt](../ev-view/forks.md#with-a-first-prompt) | Missing | None | None | |
| Enter or "Create fork" creates the fork, copies the images, and sends the prompt as the first message; with no prompt and no images the fork stays idle | [Forks: With a first prompt](../ev-view/forks.md#with-a-first-prompt) | Missing | None | None | |
| Unsent review comments block it: `Remove review comments before forking. They remain with this session.`; a prompt is at most 1 MiB; images must have uploaded; `Nothing to fork from yet` | [Forks: With a first prompt](../ev-view/forks.md#with-a-first-prompt) | Missing | None | None | |
| Esc or the close mark leaves Fork mode and keeps the text as a draft; "Stop source" still stops the origin's turn | [Forks: With a first prompt](../ev-view/forks.md#with-a-first-prompt) | Missing | None | None | |
| A fork from a message opens in the column right of an open origin (adding one) or as a tab; a `/fork` fork opens in the origin's context dock or as a tab; focus does not move | [Forks: Where the fork opens](../ev-view/forks.md#where-the-fork-opens) | Missing | None | None | The old docs never describe the "context dock" |
| Refusal: `pick a recorded message of this session to fork from` | [Forks: When the server refuses](../ev-view/forks.md#when-the-server-refuses) | Missing | None | None | |
| Refusal: `fork workspace is unavailable; retain the archived history instead` | [Forks: When the server refuses](../ev-view/forks.md#when-the-server-refuses) | Missing | None | None | |
| Refusal: `a pod session's files live in its pod; close it, then fork it` | [Forks: When the server refuses](../ev-view/forks.md#when-the-server-refuses) | Missing | None | None | |
| Refusal: `the source lost attachment ...; fork from an earlier message` and `fork attachments exceed 128 MB` | [Forks: When the server refuses](../ev-view/forks.md#when-the-server-refuses) | Missing | None | None | |
| A deleted origin cannot be forked | [Forks: When the server refuses](../ev-view/forks.md#when-the-server-refuses) | Missing | None | None | |
| The origin shows "Created fork:" and the fork's title where it was made; a click opens the fork | [Forks: Follow a fork back to its origin](../ev-view/forks.md#follow-a-fork-back-to-its-origin) | Model only (`NoteKind::Fork`) | data: `ev-live/src/row/entries/tests.rs` `every_note_has_a_row_with_the_products_words` | None | No link |
| The fork shows "Forked from" and the origin's title after the copied conversation; a click opens the origin at that message, or says `The linked message is no longer available in this session.` | [Forks: Follow a fork back to its origin](../ev-view/forks.md#follow-a-fork-back-to-its-origin) | Model only (`NoteKind::Fork`) | data: same test | None | |
| The fork's session bar has a fork icon ("Forked conversation: open the original. Both use the same files.") that opens the origin at the same message | [Forks: Follow a fork back to its origin](../ev-view/forks.md#follow-a-fork-back-to-its-origin) | Missing | None | None | |
| The links are notes in each journal, not messages to the model, and keep the titles from fork time | [Forks: Follow a fork back to its origin](../ev-view/forks.md#follow-a-fork-back-to-its-origin) | Model only | None | None | |
| A fork is a top-level session in the sidebar | [Forks: Follow a fork back to its origin](../ev-view/forks.md#follow-a-fork-back-to-its-origin) | Model only (no parent) | None | None | |
| The viewer picks the new session's ID before sending, saves the pending request to disk first, and reuses the ID on a retry | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Implemented (`ev-desk/src/record/small.rs`) | unit: `small.rs` `fork_intents_save_durably_load_and_remove` | None | The record only; no request is sent |
| A pending fork request is validated before it is written | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Implemented | unit: `small.rs` `fork_intents_validate` | None | |
| Retrying a message fork: click the same fork icon again | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Missing | None | None | |
| In Fork mode the button reads "Retry saved fork" and resends the original prompt and images; later edits stay as a draft; "Open target session" opens the fork that may exist | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Missing | None | None | |
| The composer lists "Resume saved fork:" entries; File > Recovery Drafts lists each with "Retry opening fork" or "Recover fork prompt" | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Missing | None | None | |
| In Fork mode a refusal that proves no fork was made (`invalid`, `not_found`, `forbidden`) clears the pending request on a first attempt | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Missing | None | None | |
| If another viewer finished or removed a request, a retry reports it is no longer pending | [Forks: Retry and recover](../ev-view/forks.md#retry-and-recover) | Missing | None | None | |
