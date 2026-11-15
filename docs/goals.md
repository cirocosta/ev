# Goals

A goal is an objective that a session keeps working toward across turns.
Without a goal, a session stops when the model ends its turn, whether or
not the work is done. With a goal, the server asks an independent judge
after each turn whether the objective is met, and starts another turn
when it is not. The judge is Jev, a separate model that the working model
cannot influence except through the work it shows.

Use a goal for work with a checkable end, such as "make `make test` pass"
or "port every caller of `old_api` to `new_api`", when you expect the
model to stop early or to report success without proof.

In an interactive terminal session or in the viewer's composer, type:

```text
/goal make the unit tests in crates/ev-store pass without changing the tests
```

The objective becomes the first prompt, and the session works until Jev
verifies the goal, the goal pauses, or you clear it.

**A goal starts up to 8 turns on your work model by itself, and each
turn has the session's normal tools and permission mode. Each turn also
costs one request to the Jev service.** See [Costs and
budgets](#costs-and-budgets).

## Requirement: the Decisions role

Goals need the Decisions role, which is off by default. While the role is
disabled or has no API key, setting or resuming a goal fails with:

```text
goals need a completion auditor; enable the Decisions role in Settings > Defaults or over the HTTP API; see docs/decide.md
```

[ev decide](decide.md) has the procedure to enable the role. `GET
/v1/info` lists `goals` under `capabilities` once it is available.

## Lifecycle

A session has at most one goal. Setting a new goal replaces the current
one. A goal has one of four statuses, defined in
[goal.rs](../crates/ev-protocol/src/goal.rs):

```mermaid
stateDiagram-v2
    [*] --> working: set
    working --> working: not_done and turns remain
    working --> verified: verified
    working --> paused: pause, uncertain, no turns left, or failure
    paused --> working: resume
    verified --> working: resume
    working --> cleared: clear
    paused --> cleared: clear
```

| Status | Meaning |
| --- | --- |
| `working` | The session runs turns toward the objective. A session listing shows `auditing` instead while no turn runs and Jev judges the last one. |
| `verified` | Jev judged the objective complete. No further turn is queued. |
| `paused` | The server stopped continuing and recorded a reason. Nothing runs until you resume. |
| `cleared` | You removed the goal. The session behaves as if it had none. |

Pausing or clearing does not stop a turn that is running. It stops the
audit and the continuation that would follow. To stop the turn too,
interrupt it; that pauses the goal by itself. Resuming a paused goal
queues a prompt that tells the model to inspect the current state first.
Resume also restarts a verified or cleared goal.

## What happens after each turn

```mermaid
flowchart TD
    T["A turn ends"] --> Q{"Input queued or subagent pending?"}
    Q -->|yes| N["No audit; that work runs first"]
    Q -->|no| J["Jev reads the evidence"]
    J -->|verified| V["Goal verified; the session stops"]
    J -->|"not_done"| C["Server queues a turn with Jev's reason"]
    J -->|uncertain| P["Goal paused with the reason"]
    C --> T
```

The server audits a turn only when the goal is `working`, no input is
queued, and every subagent the session started has finished and
delivered its result. Input that is still queued when a turn ends runs
as the next turn first; the audit follows the last turn.

### What Jev sees

Jev has no tools and does not read your files. The server sends it one
request built from the session's journal, starting at the event that set
the goal:

| Part | Content | Bound |
| --- | --- | --- |
| Objective | The goal's objective | 16 KiB |
| Your updates | Messages you sent after the goal was set. Jev treats only the objective and these as your intent. | 8000 bytes each, 32 KiB together |
| Recent evidence | The 12 latest assistant messages and tool results, plus up to 8 older tool results | 8000 bytes for each message, 4000 for each tool result, 64 KiB together |

Tool call arguments are left out. Each tool result is labeled as
untrusted, with the tool's name and whether it failed. When a result
carries test totals or a diff that ev observed itself, those are added.
The server's own continuation prompts and skill bodies are not sent. The
whole request is at most 256 KiB, and Jev has 20 seconds to answer.

Jev answers two questions. The first is whether the work should
`finish`, `continue`, wait for you (`awaiting-user`), or is `blocked`.
The second names the main gap between the objective and the demonstrated
results. Jev is told to judge demonstrated results and not the model's
claims, so a turn that says "all tests pass" without showing a test run
is not verified.

### How a verdict becomes an effect

A choice counts only with a confidence of at least 0.8.

| Jev's choice | Verdict | Reason recorded | Effect |
| --- | --- | --- | --- |
| `finish`, confident | `verified` | `The transcript shows the asked work done` | The goal becomes `verified`. |
| `continue`, confident | `not_done` | By gap: `The checks the request calls for were not shown to pass`, `Part of the requested work is not done`, `Checks ran and show failures`, `The next step needs your decision`, or `Work the request asked for remains` | The server queues another turn, or pauses the goal when no turns remain. |
| `awaiting-user`, any confidence | `uncertain` | `The next step needs your decision or approval` | The goal pauses. |
| `blocked`, confident | `uncertain` | `Completion cannot be judged safely from the transcript` | The goal pauses. |
| `finish`, not confident | `uncertain` | `Probably done, but only N% sure` | The goal pauses. |
| `continue`, not confident | `uncertain` | `Probably not done, but only N% sure` | The goal pauses. |
| `blocked`, not confident | `uncertain` | `Cannot judge from the transcript (N% sure of that)` | The goal pauses. |

The continuation turn starts with a prompt from the server that quotes
the reason, repeats the objective, and tells the model to inspect the
current state, keep the goal's scope and permission rules, and verify
completion before its final response.

## The turn budget

Each audit uses one turn of the goal's budget. The default budget is 8
turns and the maximum is 100. When a `not_done` verdict uses the last
turn, the goal pauses with `Used its N turns; Jev: ...`.

Resuming does not reset the turns used. A goal that paused because it
used its budget pauses again after the next `not_done` verdict, so raise
the budget before you resume. Neither `/goal` in the terminal client nor
the viewer can set a budget. Use the HTTP commands: `goal.set` and
`goal.edit` both take `budget`. This example gives the current goal of
session `$id` 20 turns:

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
curl --unix-socket "$sock" -H 'X-Ev-Client: my-script' \
  -d '{"type":"goal.edit","budget":20}' \
  "http://localhost/v1/sessions/$id/commands"
```

A budget above 100 fails with `a goal budget cannot exceed 100 turns`.
If another client controls the session, the command answers `409`; see
[Session commands](http-api-commands.md).

## Control a goal

### Terminal client

| Command | Effect |
| --- | --- |
| `/goal OBJECTIVE` | Sets a goal and starts the first turn |
| `/goal pause` | Pauses the goal with the reason `You paused it` |
| `/goal resume` | Sets the goal back to `working` and, when nothing runs, queues the resume prompt |
| `/goal clear` | Clears the goal |

The status line shows `goal STATUS`, for example `goal working`. It does
not show the reason for a pause.

**The terminal client has no `/goal edit`. Any text after `/goal` other
than `pause`, `resume`, or `clear` is an objective, so `/goal edit fix
the parser` replaces your goal with a new one whose objective is `edit
fix the parser`.** `/goal` with no text is not a command, and the draft
stays.

### Viewer

The composer takes the same commands and adds `/goal edit OBJECTIVE`.
While a goal is not cleared, the inspector's **Goal** section shows its
state (**Working**, **Jev is checking**, **Paused**, **Verified**), turns
used, and full objective as Markdown. Active goals offer **Pause** and
**Edit**; paused goals offer **Resume** and **Edit**. All offer **Clear**.
The composer keeps its goal color and indicator when the inspector is
folded or hidden. Verdicts remain below the turns they judged in the feed.
[Plan mode](ev-view/planning.md) describes these controls, and
[Composer](ev-view/composer.md) the commands.

### HTTP API

The commands are `goal.set`, `goal.edit`, `goal.pause`, `goal.resume`,
and `goal.clear`, sent to `POST /v1/sessions/{id}/commands`.
[Session commands](http-api-commands.md) lists their fields,
preconditions, and what a repeated command does.

### Editing a goal

An edit changes the objective, the budget, or both, and keeps the turns
used and the verdict history. If you edit the objective while Jev judges
a turn, the server discards that verdict and queues a turn that tells
the model the goal changed. A message sent during the goal is a lighter
way to adjust it: Jev reads your later messages as amendments to the
objective.

## Every way a goal pauses

A paused goal records one reason.

| Reason | Cause |
| --- | --- |
| `You paused it` | A pause command from any client |
| `The turn was stopped` | You interrupted the turn |
| `The turn failed: ERROR` | The turn ended with an error, for example a provider failure |
| `Used its N turns; Jev: REASON` | A `not_done` verdict used the last turn of the budget |
| One of the `uncertain` reasons in the table above | Jev could not confirm that the work should finish or continue |
| `The completion auditor is disabled or its hourly budget is exhausted` | The Decisions role was turned off after the goal started, or its hourly budget is spent |
| `The completion auditor could not judge the turn: ERROR` | The request to Jev failed. `ERROR` is, for example, `jev did not answer; try again later` or `jev answered with HTTP status N; check Decisions credentials or try again later`. |
| `Could not record completion audit: ERROR` | The verdict could not be written to the session's journal |
| `The completion auditor failed internally; resume after checking its configuration` | The audit crashed inside the server |
| `The server restarted; inspect the current state before resuming` | The server restarted while the goal was `working` |

After any pause, fix the cause, then resume. A resume while the Decisions
role is unavailable fails with the error in
[Requirement](#requirement-the-decisions-role).

## Interactions

**Plan mode.** You cannot set or resume a goal while Plan mode is on:
`leave planning mode before starting a goal`. You cannot change Plan mode
while a goal is working or being audited: `Pause or clear the goal before
changing Plan mode`. Accepting a plan (`/plan implement` in the terminal
client) leaves Plan mode and sets a goal whose objective is the full text
of the plan, with the default budget. It needs the Decisions role too,
and a paused goal from earlier blocks it with `clear the paused goal
before goal-backed implementation`. See [Plan mode](ev-view/planning.md).

**Forks.** A fork does not copy the goal. It starts without one, and the
origin keeps its own. See [Forks](ev-view/forks.md).

**Subagents.** The server does not audit a turn while a subagent that the
session started is still running or has not delivered its result. The
audit runs after the turn that receives the result. See
[Subagents](subagents.md).

**Server restarts.** A restart ends the running turn as interrupted,
discards queued input, and pauses a `working` goal. The server does not
continue the goal by itself, because a tool may have changed files
before the restart. Inspect the state, then resume.

## Costs and budgets

A goal spends two things.

- **Work model turns.** Every continuation is a full turn on the
  session's model, with the conversation so far as context. The turn
  budget caps the number of audits, and so the number of continuations.
- **Jev requests.** Every audit is one request to the Jev service. A
  verdict records the tokens Jev counted.

Jev requests draw on the hourly budget of the Decisions role, 20 by
default. All sessions on the server share it, and so do the `decide`,
`verify_claim`, and `rank_evidence` tools and [ev decide](decide.md).
While the role is enabled, the server also asks Jev, in the background,
about the last finished turn of each idle top-level session, and those
audits use the same budget. The count covers the last 60 minutes, is kept in memory, and starts again when the server restarts.
When the budget is spent, a working goal pauses at its next audit. To
raise it, change `budget` in the `decisions` assignment; see
[Model providers and settings](providers.md).

## Limits

| Limit | Value |
| --- | --- |
| Goals in one session | 1; a new goal replaces the current one |
| Objective | 1 to 16384 bytes of UTF-8, or `a goal needs an objective of 1 to 16384 UTF-8 bytes` |
| Turn budget | 8 by default, at most 100 |
| Verdicts kept in the goal's history | The latest 20 |
| Confidence a choice needs | 0.8 |
| Time Jev has to answer | 20 seconds |
| Jev requests each hour, all sessions | 20 by default |

## Related

- [ev decide](decide.md): enabling the Decisions role, and Jev for
  scripts
- [Plan mode](ev-view/planning.md): plans that run as goals, and the
  inspector controls
- [Session commands](http-api-commands.md): the `goal.*` commands
- [Context](context.md): what the working model sees in each turn
- Source: [goals.rs](../crates/ev-session/src/goals.rs) for the commands
  and the audit after a turn,
  [goal.rs](../crates/ev-protocol/src/goal.rs) for statuses and the
  fold, [audit.rs](../crates/ev-provider/src/audit.rs) for the evidence
  and the verdict,
  [commands.rs](../crates/ev-cli/src/terminal/commands.rs) for the
  terminal client, and [inspector.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/inspector.rs)
  for the previous viewer's goal controls
