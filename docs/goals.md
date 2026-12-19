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
permissions. There is no goal-specific turn or time limit.

## Lifecycle

A session has at most one goal. In the terminal, starting a new goal
while another is unfinished puts a `/goal replace` command in the
composer. Press Enter to confirm or Ctrl-C to keep the current goal.

The terminal, Desk and iOS tie each change to the goal you saw. This
includes pause, resume and clear. Starting a goal can also require that
there is still no goal. If another client replaces the goal or changes
its objective, the server refuses the stale action and leaves control
with the current client. The terminal keeps your draft. Recalling it
from history preserves its original target.

If another client took control after you attached, the terminal asks
you to press Enter again to confirm a goal change. Control moves only
when the server accepts a new change. If the goal changed, cancel the
draft with Ctrl-C, check `/goal`, then enter a new command. Older servers
can reject guarded commands. Update the server before retrying.

| Status | Meaning |
| --- | --- |
| `working` | The goal can continue; the session may be waiting for queued or delegated work. |
| `complete` | The working model reported that it verified every requirement. |
| `blocked` | The model reported a persistent blocker, or ev detected repeated stalled turns. |
| `paused` | The user paused the goal, or a turn stopped, failed, or was interrupted by server recovery. |
| `budget_limited` | The optional token budget stopped continuation. |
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

A milestone records progress without resetting token usage or changing
the cap. The same words twice in a row are refused.

If a turn finishes normally without changing the goal, ev queues a
continuation only when no input or delegation result is pending. It
includes a short verification reminder, the current budget, and the
full objective as task data. The instructions for a working turn tell
the model to inspect the current state, try a different approach if
stalled, and verify all requirements.

Three consecutive empty continuations, or three consecutive goal turns
with a failed shell command and no successful tool, block the goal
automatically.

Stopping a turn pauses a working goal even when input is queued. A failed
turn also pauses it; it does not count as a stall. A server restart pauses
a working goal instead of picking it up without review: inspect the current
state before resuming. Pausing or clearing a goal does not stop a running
turn; interrupt the turn separately to stop it.

## Token budget

Use `/goal --budget TOKENS OBJECTIVE` to set a token cap before the first
turn. Goals run without a cap by default. The cap counts reported input plus output tokens from turns
that opened while the goal was working. Cached input and reasoning are
not added again. Missing usage counts as zero. This is not a hard
spending ceiling: tokens are reported after provider calls. When a call
reaches the cap while the goal is still working, ev skips requested
tools and asks for a short wrap-up without tools if needed. No automatic
goal turn follows a spent cap.

To continue a spent goal, use `/goal budget TOKENS` with a cap above
recorded usage or `/goal budget off` to remove the cap, then resume.
The API equivalent is `goal.edit` with `token_budget`. Use `0` to
remove the cap. Changing the budget preserves recorded usage. A new
goal starts fresh.

## Controls

| Command | Effect |
| --- | --- |
| `/goal` | Show the current goal's objective, status, token usage, and last milestone in the terminal. |
| `/goal OBJECTIVE` | Set a goal and queue its objective. An idle session can start it right away. |
| `/goal --budget TOKENS OBJECTIVE` | Start a goal with a token cap. |
| `/goal replace OBJECTIVE` | Explicitly replace the current goal. Accepts the same `--budget TOKENS` option. |
| `/goal pause` | Pause continuation. |
| `/goal resume` | Resume work; the model inspects what is already done. |
| `/goal clear` | Clear the goal. |
| `/goal edit` | Load the current objective into the terminal composer. Edit it and press Enter to save. |
| `/goal edit OBJECTIVE` | Change the current goal's objective in the viewer or terminal. |
| `/goal budget TOKENS\|off` | Set or remove the current goal's token cap in the terminal. |
| `/goal -- OBJECTIVE` | Start a goal with an objective that begins with a reserved goal command. |

The desktop Goal section shows the state, reason, token budget, and full
objective. A fork does not copy the goal. [Plan mode](ev-view/planning.md)
can start a goal with the accepted plan as its objective.

If you lose the reply to setting a goal, check `/goal` before starting
another one. A matching API retry can recover the original admission
receipt, but admission does not mean a turn ran. An older or incomplete
journal that cannot verify the linked input returns a conflict rather
than guessing. A working goal pauses on server restart.

The [HTTP API](http-api-routes.md#goals) lists the command fields, exact
journal and listing JSON, and model tool arguments. Provider capabilities
advertise `goals-v2` when ev can supply the tools. Claude Code owns its
tool list, so goal commands cannot start or resume work on that adapter.
[ev decide](decide.md) remains a separate tool for decisions that do need
Jev.
