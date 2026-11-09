# Plan mode and implementation

Plan mode is a setting on a session (one unit of agent work). The model
drafts a design in a shared Markdown file and presents it for review before
implementation. Use it to agree on the design, scope, and checks before
the model changes code. Choosing **Implement until verified** turns the
reviewed plan into a goal: an objective the model keeps working toward
while Jev, ev's judge, checks the work. The goal runs until Jev verifies
completion or the work pauses. Read
[Getting started](../getting-started.md#core-concepts) and
[Composer](composer.md) first, and follow
[Enable Jev](../decide.md#enable-jev) to configure completion checks.

## Mental model

The plan draft is an ordinary Markdown file at
`.ev.local/plans/<session-id>.md` in the session's working directory.
Entering Plan mode does not create the file or start a model turn (from
the model's input to its final reply). The model writes the draft during
the design discussion, then calls the `present_plan` tool to mark that
saved revision ready for review. A file's existence or the model's prose
alone does not mark it ready. The `plan` tool records a separate progress
checklist; it is not the shared design document.

Accepting the presented plan leaves Plan mode and uses its full text as
the initial goal objective. The editable draft, accepted plan, and current
goal are distinct: editing the draft after acceptance does not change
the goal.

```mermaid
stateDiagram-v2
    state "Plan mode off" as Off
    state "Drafting" as Drafting
    state "Presented" as Presented
    state "Implementing" as Implementing {
        state "Goal working" as Working
        state "Goal auditing" as Auditing
        Working --> Auditing: Turn completes
        Auditing --> Working: Not done, budget remains
    }
    state "Verified" as Verified
    state "Paused" as Paused
    [*] --> Off
    Off --> Drafting: /plan on, then send design request
    Drafting --> Presented: Save and call present_plan
    Presented --> Presented: Review and recheck unchanged draft
    Presented --> Drafting: Edit or discuss
    Presented --> Working: Implement until verified
    Auditing --> Verified: Completion verified
    Auditing --> Paused: Uncertain, unavailable, or budget exhausted
    Working --> Paused: Pause, interruption, error, or restart
    Paused --> Working: Resolve blocker or raise budget, then Resume
    Drafting --> Off: /plan off
    Presented --> Off: /plan off
```

Presentation is a review checkpoint, not approval to execute.

Implementation: `native_planning` and `implement_plan` in
[ev-session/src/planning.rs](../../crates/ev-session/src/planning.rs),
`apply_input` in [state.rs](../../crates/ev-protocol/src/state.rs), and
`Goal` in [ev-protocol/src/goal.rs](../../crates/ev-protocol/src/goal.rs).

## Before you start

The ev server refuses `present_plan` in a pod session and outside ev's
native tool loop, where ev executes the model's tool calls. A pod is the
isolated place where a pod session's core tools run. Consult
[Tool availability](../tools.md#tool-availability) for the full matrix.

Changing Plan mode (on or off) and implementing a plan both require:

- An open session with status `idle`.
- No queued work.
- No unfinished child sessions and no undelivered child results. A child
  session runs work a parent delegated; read [Subagents](../subagents.md).

Before implementing, also resolve unsent messages, attachments, review
comments, and editor drafts. Wait for file saves to finish and confirm
the result of any save whose outcome is unknown.

Exactly one client (the viewer, which is ev's macOS app; the terminal
client that `ev` and `ev resume` open; or another program that calls the
server) controls a session at a time; the others observe. If another client
controls it, the viewer asks you to confirm before you take control.

You cannot turn Plan mode on or off while a goal is working or auditing;
pause or clear the goal first. A paused goal still blocks implementation,
so clear it before choosing **Implement until verified**. A verified or
cleared goal can be replaced. You cannot start or resume a goal while Plan
mode is on.

Jev must be available before you implement: turn on the Decisions role,
the settings role that enables Jev, as
[Enable Jev](../decide.md#enable-jev) describes. The model cannot enable it
for you. Implementation does not raise provider budgets or change
configuration or permissions.

These checks live in `planning_switch_ready` in
[state.rs](../../crates/ev-protocol/src/state.rs), `implementation_ready`
and `implement_plan` in
[ev-session/src/planning.rs](../../crates/ev-session/src/planning.rs),
`implement_plan` in
[ev-view/src/session/planning.rs](../../crates/ev-view/src/session/planning.rs),
and `Session::goal` in [goals.rs](../../crates/ev-session/src/goals.rs).

## Draft, review, and implement a plan

In the viewer, Plan mode adds a Plan line to the composer, the viewer's
message input. The line sits above the message field. It shows
**Plan mode**, or **Plan ready** when the presented draft matches the saved
file and the session is idle. Once the draft is available, its path is a
link that opens it. When the plan is ready, the line offers
**Implement until verified**.

1. Enter `/plan on` and send the design request. In the viewer, bare
   `/plan` also enters Plan mode. In the terminal client (not the viewer's
   [Terminal](terminal.md) tab), bare `/plan` toggles the setting.
2. Discuss consequential choices. The model drafts early, rereads your
   edits, and resolves material decisions before presenting the saved
   revision.
3. In the viewer, click the draft path on the Plan line to review or edit
   the draft. In the terminal client, open
   `.ev.local/plans/<session-id>.md` in the session's working directory
   with your editor. Save edits before asking the model to revise or
   present the plan again.
4. When the idle viewer shows **Plan ready**, choose
   **Implement until verified**. In either client, you can send
   `/plan implement` instead. This accepts the saved revision and starts
   implementation as an audited goal in the same session.

Presentation requires nonempty UTF-8 text, with a ceiling of 256 KiB.
Implementation has the smaller 16 KiB ceiling described in
[Accept the saved scope](#accept-the-saved-scope).

Any of these clears **Plan ready**, and the model must present the plan
again: a new message, a draft save through the viewer, an explicit mode
change, or a failed or interrupted planning turn. Review a changed saved
revision before asking the model to present it again.

The viewer does not watch the file. After you change it outside the
viewer, click the refresh icon with the tooltip **Recheck plan** on the
Plan line, and the viewer compares the saved version.
If a recheck finds that a presented revision no longer matches the saved
file, the Plan line shows **Plan changed; review and present it again**.
It hides **Implement until verified** until the model presents the plan
again.

Implementation: `with_plan_file` in
[files.rs](../../crates/ev-session/src/files.rs), `clear_proposal` in
[state.rs](../../crates/ev-protocol/src/state.rs), and the client actions in
[ev-view/src/session/planning.rs](../../crates/ev-view/src/session/planning.rs)
and [commands.rs](../../crates/ev-cli/src/terminal/commands.rs). The
`interactive` function in [app.rs](../../crates/ev-cli/src/app.rs) starts
the terminal client.

## Write a useful plan

The model's planning guidance suggests these sections:

| Section | Content |
| --- | --- |
| Objective | Reason for the work and intended outcome |
| Scope | Observable behavior and non-goals |
| Approach | Decisions, rationale, and implementation steps |
| Verification | Observable acceptance criteria and checks |
| Risks or assumptions | Material uncertainty and explicit defaults |

Combine or omit irrelevant sections. An optional WHEN/THEN scenario can
clarify behavior; put verification beside steps when sequencing matters.
These are writing conventions, not a required schema or parser. Keep
unresolved choices visible until the discussion resolves them.

Implementation: `planning_context` and the native planning guidance in
[context.rs](../../crates/ev-session/src/context.rs).

## Accept the saved scope

The client submits the exact saved version and text you reviewed. The
server checks that both match the current file and the presented plan.
The server records acceptance as a single entry in the journal, its
append-only record of the session. Leaving Plan mode and requesting
implementation happen together or not at all.

The full accepted text becomes the fixed initial goal objective, with a
ceiling of 16 KiB measured in UTF-8 bytes. The server refuses larger plans
before acceptance: shorten the plan and have the model present it again.
Nothing silently summarizes or truncates the objective.

Later draft changes do not expand the accepted scope. The implementation
prompt tells the model to compare the live draft and report material
divergence instead of widening the scope. You can explicitly edit the
goal, but editing the plan file does not edit it.

Implementation: `implement_plan` in
[ev-session/src/planning.rs](../../crates/ev-session/src/planning.rs),
`Input::check_implementation` in
[event.rs](../../crates/ev-protocol/src/event.rs), and `apply_input` in
[state.rs](../../crates/ev-protocol/src/state.rs). The implementation prompt
comes from `input_message` in
[runtime.rs](../../crates/ev-session/src/runtime.rs).

## Completion audits and budget

Implementation starts with the default goal budget of 8 audited turns,
not an unlimited run. After a completed turn, Jev checks the work against
the objective. If work remains and the budget permits it, the server
requests another turn. An uncertain audit, interruption, error, server
restart, or exhausted budget can pause the goal. Inspect the feed (the
viewer surface that shows one session) and resolve the reported blocker
before resuming. Read [Feed](feed.md) for its controls.

Resuming does not reset the used-turn count. A goal that has exhausted its
budget pauses again after the next audit that reports unfinished work.
To give it more turns, raise its budget before resuming: send a
`goal.edit` command such as `{"type":"goal.edit","budget":16}` from
the client that controls the session, as
[Session commands](../http-api-commands.md) describes;
[Reach the server](../http-api.md#reach-the-server) explains addresses and
authentication. The ceiling is 100 turns. Neither the viewer nor the
terminal client exposes budget editing.

Implementation: `after_turn` and budget validation in
[goals.rs](../../crates/ev-session/src/goals.rs), `Goal::apply` in
[ev-protocol/src/goal.rs](../../crates/ev-protocol/src/goal.rs), and
`change_goal` in
[sessions.rs](../../crates/ev-server/src/sessions.rs).

## Read the goal while it runs

Implementation leaves a compact goal header above the feed. Its title is
a display label; execution and verification receive the full objective.
Choose **Pause** or **Resume** from the header. Below its title,
**View accepted plan** opens a read-only Markdown reader. For goals you
start directly with the `/goal` slash command, the button reads
**View goal** instead; read [Slash commands](commands.md#slash-commands).
The **...** menu offers **Verification history**, **View current goal**,
**Edit goal** while active or paused, and **Clear goal**. For goals from an
accepted plan, it also offers **Open plan draft**, which opens the editable
file.

Working and auditing goals keep the **Goal** color and mode label in the
composer. Paused goals show **Goal paused** with the same styling. Verified
or cleared goals return an empty composer to neutral.

The reader temporarily replaces the feed area. It scrolls independently
and keeps the goal header and composer visible. Choose
**Back to conversation** or press Escape to return. The composer draft is
preserved. Long pause reasons and verification history live in this reader
rather than the header.

The [Timeline](feed.md#timeline) panel stays hidden while the reader is
open. While a goal exists and is not cleared, a pane shorter than 600 px
also hides the timeline. The composer editor scrolls within the space left
and keeps your text.

**View accepted plan** opens the original accepted content and version,
not the current draft file. If an explicit goal edit changes scope,
**Scope changed** appears and the reader offers **View current goal**
separately.

Implementation: [ev-view/src/goal.rs](../../crates/ev-view/src/goal.rs),
[goal_details.rs](../../crates/ev-view/src/session/goal_details.rs),
[composer.rs](../../crates/ev-view/src/composer.rs), and `timeline` in
[strip.rs](../../crates/ev-view/src/session/strip.rs).

## Retry and recover

If the implementation request gets no reply, for example because the
connection drops, it may still have succeeded. The viewer retains the exact
attempt and shows **Retry implementation**, or **Implementing...** while
the request is in flight. In the terminal client, send `/plan implement`
again. Either action resends the same input ID (the identifier the client
gives each input so the server can recognize a repeat) and the same plan
snapshot. The server deduplicates an exact retry even after the file
changes, Plan mode exits, or Jev's configuration changes. Reusing the ID
for different content conflicts.

A definitive refusal releases the retained attempt. Resolve the indicated
blocker before trying again. Neither client automatically submits a new
implementation request.

Reconnecting restores the presented-plan state from the journal. On server
restart, recovery can discard an accepted input that has not started, and
interrupted tool calls can retain unknown outcomes. Acceptance does not
promise eventual execution. Check the feed before requesting work again.

Implementation: `implement_plan` and its recovery tests in
[ev-session/src/planning.rs](../../crates/ev-session/src/planning.rs),
[ev-view/src/session/planning.rs](../../crates/ev-view/src/session/planning.rs),
and [commands.rs](../../crates/ev-cli/src/terminal/commands.rs).

## Pitfalls and invariants

- Plan mode guides the model; it is not a sandbox and does not grant
  permissions. The session's permission mode (`full-access` or `ask`) and
  its approvals (your yes or no on pending tool calls) still apply.
- `/plan off` leaves the mode without requesting implementation. The draft
  file remains available.
