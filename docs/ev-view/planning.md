# Plan mode

Plan mode is a setting on a session, one unit of agent work that the ev
server owns. While it is on, the model researches and writes a plan in a
Markdown file instead of changing code. You review and edit that file,
and when you accept it the session implements it as a goal: an objective
the model keeps working toward, turn after turn, until it verifies the
plan is complete or continuation stops.

Use Plan mode when you want to agree on scope, design, and checks before
any code changes. The smallest example, typed in the viewer's
[Composer](composer.md):

```text
/plan Add a --dry-run flag to the export command.
```

Typing `/plan` and a space turns the message box into Plan mode: the
command leaves the box, the box takes Plan mode's color, and the words
after it stay as your next message. A word such as `/planner` stays
text. Home's box does the same: the new session confirms Plan mode
before it sends the words. `/goal` on Home starts the session with
the words as its goal.

From a script, `ev ask --plan -- "Add a --dry-run flag"` turns Plan mode
on just before it sends the prompt, in a new session or in an idle one
named with `--id`. With `--input`, `--id` names a session to create or
retry rather than only one to continue. Without `--plan`, a prompt that
starts with `/plan` is sent as written, from arguments or stdin. Plan
mode stays on after the turn. If the server refuses the switch or its
answer is lost, ev sends no prompt and fails, as one object with
`--json`. Native plan presentation depends on the provider; pods and
Claude connections get the planning guidance without `present_plan`.

The model drafts the plan and presents it. When the line above the
message field reads **Plan ready**, click **Implement until complete**.

In the terminal, use `/plan on` and send a planning prompt. Read the
saved Markdown with `/plan show`. When the saved revision is presented,
`/plan implement` starts a goal to carry it out. If the file changed
after presentation, ask the model to present it again before implementing.
If the implementation reply is lost, `/plan implement` retries the same
revision. To abandon an unconfirmed retry, run `/plan implement forget`
twice. The first command warns that the earlier request may have succeeded.

**Plan mode is guidance for the model. It is not a sandbox and grants no
permissions: the session's permission mode and approvals apply as
before.** A `read-only` session cannot save a plan draft, because the
draft is a file the model writes.

## How it works

```mermaid
stateDiagram-v2
    [*] --> Off
    Off --> Drafting: /plan
    Drafting --> Presented: model calls present_plan
    Presented --> Drafting: new message or draft save
    Presented --> Implementing: Implement until complete
    Implementing --> Complete: model verifies and calls update_goal
    Implementing --> Paused: stopped, failed, or restarted
    Implementing --> Blocked: repeated stalls
    Implementing --> BudgetLimited: limit reached
    Paused --> Implementing: Resume
    Drafting --> Off: Backspace in the empty box
    Presented --> Off: Backspace in the empty box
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

- You can turn Plan mode on or off while a turn is running. The current
  turn keeps its mode, and the switch applies when it ends. The next
  turn can come from queued input or a child result. While a switch is
  pending, Enter queues your message instead of steering the running turn.
  To address that turn directly, choose **Steer current turn** in the
  viewer or use `/steer TEXT` in the terminal. If that turn has ended,
  ev refuses the steer rather than delivering it to the next turn.
- A queued message keeps the Plan selection it was sent with. If the
  selection changes before the server accepts it, the message stays in
  the composer for review. If the result is unknown, **Retry queue**
  sends the same request. **Forget queue retry** requires confirmation:
  the earlier request may already have been accepted.
- Implementing a plan still requires an idle, open session: no running
  turn, no queued input, and no unfinished or undelivered child work.
- You cannot change Plan mode while a goal is working:
  `Pause or clear the goal before changing Plan mode`. You cannot start
  or resume a goal while Plan mode is on.
- `present_plan` is not available in a pod session (a session whose tools
  run in a container or Kubernetes pod; see [Remote work](../remote.md)) or
  with a provider that uses the `claude` adapter. Without it a plan
  cannot become ready, so it cannot be implemented from Plan mode.
- Goal-backed implementation needs the ev goal tools, not the Decisions
  role. The API also accepts an implementation without a goal.

## Draft and review

1. Type `/plan` and a space, or pick the `/plan` chip. The box takes
   Plan mode's color and asks you to describe what to plan; entering the
   mode does not create a file. A request that the server refuses says
   why and leaves your words.
2. Send your request. Answer the model's questions; it revises the draft
   as you go.
3. Read the draft. The Plan line above the message field shows the
   file's path once the file exists; click it to open the file in the
   viewer's editor (see [Documents](documents.md)). You can edit and
   save it there. Ask the model to continue: it rereads the file before
   it revises it.
4. Wait for **Plan ready**.

On Home, the viewer waits for the new session and confirmation of its
Plan selection before sending the first request. If it cannot establish
the session identity, or the session was replaced, it keeps the draft
and photos local for review. An edit while the session opens also stops
automatic submission; review the draft and send it from the session. If
the first message is refused or its result is unknown, its text and
photos remain for manual retry. The retry uses the same input and does
not upload the same photos again.

The Plan line appears once there is something to act on: a draft
file, a failed check, or a ready plan. It starts with a state label,
followed by the draft's path or a note about the file:

| Plan line | Meaning |
| --- | --- |
| **Plan mode** | The mode is on, a draft exists, and no presented plan is ready. |
| **Plan ready** | The model presented the plan, the saved file still matches what it presented, and the session is idle. |
| **Plan changed; review and present it again** | Shown after the path: the file changed after the model presented it. |
| **Plan draft check failed** | The viewer could not read the file. |
| **Plan** | The mode is off, no uncleared goal remains, and the draft from earlier is still available. |

A plan stops being ready when you send a new message, when the draft is
saved through the viewer, when Plan mode is switched, or when a turn
fails or is interrupted. Ask the model to present it again.

The viewer does not watch the file. After you change it with another
program, click the refresh icon on the Plan line (tooltip **Recheck
plan**).

To leave without implementing, press Backspace in the empty message
box. The draft file stays.

## Implement the plan

When the Plan line reads **Plan ready**, click **Implement until
complete**. First clear your own unsent work:
the viewer refuses while the message field holds text or attachments,
a send is pending, or a draft editor or file has unsaved work. If another
client controls the session, the first click asks you to take control;
click again to take control and implement.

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
retry. The retry disappears if the plan moves on or its presented
version changes.

## While the goal runs

The working model checks each requirement against the accepted plan and
calls `update_goal` when it verifies completion. If no update arrives, ev
continues while the goal is working and its optional token budget permits
it. The handoff starts without a token cap. A stopped or failed turn or a
restart pauses the goal.

The inspector's **Goal** section shows the status, token usage and
objective. Historical goals may show **Verified**. Use **Pause** or
**Resume** for a working or paused goal, **Edit** to change its objective
in the inspector, and **Clear** to remove it. Resuming preserves usage.
A goal stopped by its budget can resume once its cap is raised or removed.
The composer keeps its goal color and status when the inspector is hidden.

The inspector's **Plan** section shows the progress checklist recorded by
the `plan` tool. It is separate from the Plan mode draft. Use the Plan
line above the composer to open or recheck that draft when the line is
available. The line is hidden after Plan mode ends while a goal remains.

To set, raise or remove a token cap, send `goal.edit` with `token_budget`
through the [session API](../http-api-commands.md#goals).

A goal does not need Plan mode. Typing `/goal` and a space turns the composer into
Goal mode; Enter sets its text as the objective and starts the goal
directly, with the same tools and Goal section. Goals cannot include
photos: remove the photos before setting a goal, or send them in a message.
On Home, a goal with photos does not create a session. If a photo is added
while a workspace is being prepared, the resulting session keeps the goal
draft and photo for review instead of sending the goal or uploading the
photo.

[Goals](../goals.md) covers the token budget and stop conditions.

## Mode changes in the feed

The [feed](feed.md) marks each change of mode with a thin horizontal
separator: Plan mode turned on or off, a plan accepted for
implementation, and a goal started, replaced, paused, resumed, completed,
blocked, budget-limited, or cleared. Legacy verification has its own label.

- A separator comes from a recorded event, so it is still there after a
  reconnect or a replay of the session.
- Accepting a plan draws one separator, not one for leaving Plan mode
  and another for starting the goal.
- A goal edit, a state set again to what it already was, and a legacy audit
  verdict that queues another turn draw none.
- A separator is not a button and not a message from the model. It stays
  visible beside folded tool calls and is left out of copied answer text.
- A fork does not copy the source session's planning and goal events, so
  it shows no separators for them.

## For contributors

- [planning.rs](../../crates/ev-session/src/planning.rs) (ev-session):
  `present_plan`, the readiness checks, and `implement_plan`, the
  single-entry handoff.
- [goals.rs](../../crates/ev-session/src/goals.rs): `Session::goal` for
  set, edit, pause, resume, and clear. `after_turn` queues a continuation
  when the working goal and pending work permit it.
- [goal.rs](../../crates/ev-protocol/src/goal.rs): `Goal`, its statuses,
  optional token budget, and historical audit verdicts.
- [state.rs](../../crates/ev-protocol/src/state.rs):
  `planning_switch_ready`, and the events that clear a presented plan.
- [context.rs](../../crates/ev-session/src/context.rs): the planning
  instructions the model receives.
- [plan_ops.rs](../../crates/ev-desk/src/plan_ops.rs) and
  [plan.rs](../../crates/ev-desk/src/chrome/plan.rs): the viewer's Plan
  actions and presentation.
