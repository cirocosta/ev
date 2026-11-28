# Goals

A goal is an objective the session keeps working toward across turns. The
working model checks its work and records completion. No second model
judges the goal, and the Decisions role is not required.

In the terminal or viewer composer, type:

```text
/goal make the unit tests in crates/ev-store pass without changing the tests
```

Choose an objective with a checkable end. Each turn has the session's
normal permissions and approval requirements. A goal does not grant new
permissions and can start up to eight turns by default.

## Lifecycle

A session has at most one goal. Setting a new one replaces the old one.

| Status | Meaning |
| --- | --- |
| `working` | The goal can continue; the session may be waiting for queued or delegated work. |
| `complete` | The working model reported that it verified every requirement. |
| `blocked` | The model reported a persistent blocker, or ev detected repeated stalled turns. |
| `paused` | The user paused the goal, or a turn stopped, failed, or was interrupted by server recovery. |
| `budget_limited` | A turn or token limit stopped continuation. |
| `cleared` | The goal was removed. The journal retains the last goal. |
| `verified` | Historical only: an old Jev audit verified the goal. |

The model reads the current objective and revision with `get_goal`. It
checks every requirement against current evidence before calling
`update_goal` with `complete`. An edit changes the revision, so a delayed
update cannot complete the new objective. The model may report `blocked`
when the same blocker persists across three goal turns despite trying
alternatives, or `paused` at the user's explicit request.

## Milestones

A goal can be open-ended: "triage issues until none is left" has no end
the model can plan toward while issues keep arriving. For such work the
model records a milestone when a broad part of the objective is finished
and verified, by calling `update_goal` with `milestone` and one sentence
on the outcome. Milestones are rare: a step, a batch of a few items or a
finished turn is not one, and most goals reach none before they are
complete. The goal stays `working`. The journal keeps each
milestone as a `goal` record with action `milestone`, and the goal carries
their count (`milestones`) and the latest one's words (`milestone`).

A milestone is evidence of progress, so it starts the turn count again:
the turn budget limits the turns a goal may take without reaching one. The
token budget is not affected. The same words twice in a row are refused.
Servers that record milestones list `goal-milestones-v1` in
`capabilities`.

If a turn finishes normally without changing the goal, ev queues a
continuation only when no input or delegation result is pending. That
prompt repeats the full objective as data, not extra authorization, and
asks the model to inspect the current state, try a different approach if
stalled, and verify all requirements. Three consecutive empty
continuations, or three consecutive goal turns with a failed shell command
and no successful tool, block the goal automatically.

Stopping a turn pauses a working goal even when input is queued. A failed
turn also pauses it; it does not count as a stall. A server restart pauses
a working goal instead of picking it up without review: inspect the current
state before resuming. Pausing or clearing a goal does not stop a running
turn; interrupt the turn separately to stop it.

## Budgets

The turn budget defaults to 8 and cannot exceed 100. A goal counts turns
that opened while it was working since it was set or since its last
milestone; the first turn counts. The optional
`token_budget` counts reported input plus output tokens from those turns.
Cached input and reasoning are not added again. Missing usage counts as
zero. Tokens are reported after provider calls, so this is not a hard
spending ceiling. If a call reaches the limit and the model is still
working, ev skips the requested tools and asks for a short wrap-up without
tools. That wrap-up can also spend tokens. No goal turn follows a spent
budget.

An edit preserves usage. Resuming a spent goal requires raising the spent
limit or removing the token limit; it does not reset either counter. A new
goal starts fresh. Set budgets through `goal.set` or `goal.edit`; the
terminal and viewer use defaults when setting a goal.

For a Goal stopped by its turn limit, [extend and continue](http-api-goal-extension.md)
raises the persistent limit in one owner command without changing its
objective or resetting usage. Raising 8 to 12 leaves four turns now if
eight were used, and later milestones start a fresh 12-turn window.
Adding turns cannot continue a Goal stopped by its token ceiling.

## Controls

| Command | Effect |
| --- | --- |
| `/goal OBJECTIVE` | Set a goal and start its first turn. |
| `/goal pause` | Pause continuation. |
| `/goal resume` | Resume work; the model inspects what is already done. |
| `/goal clear` | Clear the goal. |
| `/goal edit OBJECTIVE` | Change the objective in the viewer. In the terminal `edit OBJECTIVE` is treated as a new objective. |

The viewer's Goal section shows the state, reason, turn usage, and full
objective. A fork does not copy the goal. [Plan mode](ev-view/planning.md)
can start a goal with the accepted plan as its objective.

The [HTTP API](http-api-commands.md#goals) lists the command fields, exact
journal and listing JSON, and model tool arguments. Provider capabilities
advertise `goals-v2` when ev can supply the tools. Claude Code owns its
tool list, so goal commands cannot start or resume work on that adapter.
[ev decide](decide.md) remains a separate tool for decisions that do need
Jev.
