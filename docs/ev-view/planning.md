# Plan mode

Plan mode is a setting on a session, one unit of agent work that the ev
server owns. While it is on, the model researches and writes a plan in a
Markdown file instead of changing code. You review and edit that file,
and when you accept it the session implements it as a goal: an objective
the model keeps working toward, turn after turn, until an independent
judge verifies that it is done.

Use Plan mode when you want to agree on scope, design, and checks before
any code changes. The smallest example, typed in the viewer's
[Composer](composer.md):

```text
/plan on
Add a --dry-run flag to the export command.
```

The model drafts the plan and presents it. When the line above the
message field reads **Plan ready**, click **Implement until verified**.

**Plan mode is guidance for the model. It is not a sandbox and grants no
permissions: the session's permission mode and approvals apply as
before.** A `read-only` session cannot save a plan draft, because the
draft is a file the model writes.

## How it works

```mermaid
stateDiagram-v2
    [*] --> Off
    Off --> Drafting: /plan on
    Drafting --> Presented: model calls present_plan
    Presented --> Drafting: new message or draft save
    Presented --> Implementing: Implement until verified
    Implementing --> Verified: judge verifies
    Implementing --> Paused: stopped, failed, uncertain, or out of turns
    Paused --> Implementing: Resume
    Drafting --> Off: /plan off
    Presented --> Off: /plan off
```

The plan draft is an ordinary file in the session's working directory:

```text
.ev.local/plans/<session-id>.md
```

Turning Plan mode on does not create the file or start a turn (a turn
runs from the input the model receives to its final reply). Your next
message starts the discussion. The model writes the draft with its
normal file tools, then calls the `present_plan` tool to mark the saved
revision as ready for your review. Presenting is not approval: nothing is
implemented until you ask for it.

The `plan` tool is something else. It records the progress checklist
that the [feed](feed.md) shows inside a turn; it is not this document.

The model's planning instructions suggest these sections, combined or
omitted for small changes: Objective, Scope, Approach, Verification, and
material risks or assumptions.

## Before you start

- Turning Plan mode on or off, and implementing a plan, need an idle,
  open session: no running turn, no queued input, and no child session
  that is unfinished or whose result is undelivered. Otherwise the
  request is refused with `Plan mode requires an idle, open session;
  stop or finish pending work first`.
- You cannot change Plan mode while a goal is working or being checked:
  `Pause or clear the goal before changing Plan mode`. You cannot start
  or resume a goal while Plan mode is on.
- `present_plan` is not available in a pod session (a session whose tools
  run in a container or Kubernetes pod; see [Remote work](../remote.md)) or
  with a provider that uses the `claude` adapter. Without it a plan
  cannot become ready, so it cannot be implemented from Plan mode.
- Implementing needs the judge. It is on when the Decisions role is
  configured; see [ev decide](../decide.md). Without it the server
  answers `plan implementation needs a completion auditor; enable the
  Decisions role in Settings > Defaults or over the HTTP API; see
  docs/decide.md`.

## Draft and review

1. Type `/plan on`, or `/plan`, and press Enter. The viewer confirms with
   `Plan mode is on. Send a prompt to create or revise the draft;
   entering mode does not create a file.`
2. Send your request. Answer the model's questions; it revises the draft
   as you go.
3. Read the draft. The Plan line above the message field shows the
   file's path once the file exists; click it to open the file in the
   viewer's editor (see [Documents](documents.md)). You can edit and
   save it there. Ask the model to continue: it rereads the file before
   it revises it.
4. Wait for **Plan ready**.

The Plan line starts with a state label, followed by the draft's path
or a note about the file:

| Plan line | Meaning |
| --- | --- |
| **Plan mode** | The mode is on, and no presented plan is ready. |
| **Plan ready** | The model presented the plan, the saved file still matches what it presented, and the session is idle. |
| **Plan changed; review and present it again** | Shown after the path: the file changed after the model presented it. |
| **Plan draft not created yet** | The file does not exist. |
| **Plan draft check failed** | The viewer could not read the file. |
| **Plan** | The mode is off, no goal is in progress, and the draft from earlier is still available. |

A plan stops being ready when you send a new message, when the draft is
saved through the viewer, when Plan mode is switched, or when a turn
fails or is interrupted. Ask the model to present it again.

The viewer does not watch the file. After you change it with another
program, click the refresh icon on the Plan line (tooltip **Recheck
plan**).

To leave without implementing, type `/plan off`. The draft file stays.

## Implement the plan

When the Plan line reads **Plan ready**, click **Implement until
verified**, or type `/plan implement`. First clear your own unsent work:
the viewer refuses while the message field holds text, or while
attachments, review comments, a fork draft, an unsaved file, or a
pending send exist.

Acceptance is one step. The viewer sends the exact version and text of
the plan that you reviewed. The server checks them against the file and
against what the model presented, then records a single journal entry
that leaves Plan mode, sets the goal, and starts the first turn. If the
file changed in between, the server answers `saved plan changed; reload,
review and present it again`.

| Limit | Value |
| --- | --- |
| Plan that can be presented | Nonempty UTF-8 text of at most 256 KiB |
| Plan that can be implemented | At most 16 KiB |
| Turns before the goal pauses | 8 by default |
| Largest turn budget | 100 |

The full text of the accepted plan becomes the goal's objective. Nothing
summarizes or shortens it; a plan over 16 KiB is refused with `plan
implementation requires a plan of at most 16 KiB; shorten and present it
again`. A paused goal from earlier also blocks acceptance: `clear the
paused goal before goal-backed implementation`.

Editing the draft file after acceptance does not change the goal. The
model is told to compare the live draft with the accepted plan and to
report a material difference instead of widening the scope.

If the request gets no reply, for example because the connection
dropped, it may still have succeeded. The Plan line shows **Retry
implementation**, which resends the same request; the server recognizes
the repeat and does not start a second run. A definite refusal clears the
retry.

## While the goal runs

After each finished turn, the judge (named Jev in the viewer) reads the
session and gives a verdict:

| Verdict | Result |
| --- | --- |
| Verified | The goal is **Verified**, and no further turn is queued. |
| Not done, turns remain | The server queues another turn with the judge's reason. |
| Not done, no turns remain | The goal pauses with `Used its N turns` and the reason. |
| Uncertain, or the judge is unavailable | The goal pauses with the reason. |

The goal also pauses when you stop a turn (`The turn was stopped`), when
a turn fails (`The turn failed: ...`), and when the server restarts (`The
server restarted; inspect the current state before resuming`). The
Decisions role has an hourly budget; when it is spent, the goal pauses
with `The completion auditor is disabled or its hourly budget is
exhausted`.

The inspector's **Goal** section shows **Working**, **Jev is checking**,
**Paused**, or **Verified**, followed by **Turn N of M** and the full
objective as Markdown. Active goals offer **Pause** and **Edit**; paused
goals offer **Resume** and **Edit**. Resuming does not reset the turns used.
A verified goal offers **Clear**, which is also available for active and
paused goals. Editing first puts `/goal edit OBJECTIVE` in an empty
composer; an existing composer draft stays intact.

The **Plan** section opens the available draft file in the editor, even
after Plan mode ends or when no progress steps have been recorded. The
section offers **Recheck** when a draft is unavailable, so a paused goal
can recover from a failed check without sending a message. The
viewer does not show a separate accepted-plan reader. Verdicts stay below
the turns they judged in the conversation, and the timeline stays
available. The composer keeps its goal color and indicator when the
inspector is folded or hidden.

The viewer has no control for the turn budget. To raise it, send a
`goal.edit` command with a `budget`; see
[Session commands](../http-api-commands.md).

A goal does not need Plan mode. `/goal <objective>` in the composer
starts one directly, with the same judge, budget, and Goal section.
[Goals](../goals.md) covers goals on their own: what the judge sees, the
turn budget, and every way a goal pauses.

## Mode changes in the feed

The [feed](feed.md) marks each change of mode with a thin horizontal
separator: Plan mode turned on or off, a plan accepted for
implementation, and a goal started, replaced, paused, resumed, verified,
or cleared.

- A separator comes from a recorded event, so it is still there after a
  reconnect or a replay of the session.
- Accepting a plan draws one separator, not one for leaving Plan mode
  and another for starting the goal.
- A goal edit, a state set again to what it already was, and a judge
  verdict that queues another turn draw none.
- A separator is not a button and not a message from the model. It stays
  visible beside folded tool calls and is left out of copied answer text.
- Review comments made before separators existed keep their targets.
- A fork does not copy the source session's planning and goal events, so
  it shows no separators for them.

## For contributors

- [planning.rs](../../crates/ev-session/src/planning.rs) (ev-session):
  `present_plan`, the readiness checks, and `implement_plan`, the
  single-entry handoff.
- [goals.rs](../../crates/ev-session/src/goals.rs): `Session::goal` for
  set, edit, pause, resume, and clear, and `after_turn`, which runs the
  audit and queues the next turn.
- [goal.rs](../../crates/ev-protocol/src/goal.rs): `Goal`, its statuses,
  verdicts, and `DEFAULT_GOAL_BUDGET`.
- [state.rs](../../crates/ev-protocol/src/state.rs):
  `planning_switch_ready`, and the events that clear a presented plan.
- [context.rs](../../crates/ev-session/src/context.rs): the planning
  instructions the model receives.
- [session/planning.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/planning.rs)
  (ev-view): the Plan line, the recheck, and the implement request.
- [inspector.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/inspector.rs) and
  [judging.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/judging.rs):
  the goal controls and verdicts in the feed.
- The Decisions role resolves to the judge in `ev-provider`; start from
  `goals_available` in [goals.rs](../../crates/ev-session/src/goals.rs).
