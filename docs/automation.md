# Automation and memory

Use planning for a document you review before implementation, goals for work
across turns, and subagents for separate tasks. Background companions summarize
recorded activity.
These features do not grant additional tool permissions.

## Write a plan

In an idle session, enter `/plan`, then send the task. Enabling Plan mode alone
does not start a turn or create a file. Planning guidance directs the model to:

```text
.ev.local/plans/SESSION_ID.md
```

The path belongs to the session's working directory on the executing machine.
The document is an ordinary Markdown file. Open its link in the viewer to edit
it. Saving does not send a message; tell the model when to read your changes.

Enter `/plan off` before asking for implementation. `/plan on` returns to the
same path. Mode and path survive reconnects and server restarts. A fork starts
in normal mode with its own plan path; it does not copy the file.

Mode changes require an idle session without pending input or child work.
Pause a working goal first. Planning is model guidance, not a tool sandbox.
The model's `plan` progress checklist is separate from this document. Add
`.ev.local/` to your repository's ignore rules if you want drafts untracked.

## Work toward a goal

Goals need the Jev completion auditor through a Typesafe connection on the
executing machine. Configure the connection in **Settings > Providers**, then
enable and select it for **Decisions** in **Settings > Defaults**. Decisions is
disabled by default. See [providers](providers.md).

Leave Plan mode and state a checkable outcome:

```text
/goal make TestAttach pass 20 consecutive runs
```

The goal starts work and can continue across turns. Its default budget is eight
turns. Jev audits completion separately from the working model's claim.
A verified result completes the goal. A stopped or failed turn, an uncertain
audit, or an exhausted turn or audit budget pauses it.

```text
/goal pause
/goal resume
/goal clear
```

Resume needs Decisions available and Plan mode off. You can pause or clear a goal
when Decisions is disabled. Inspect the pause reason and actual test or tool
results before resuming. An auditor judgment does not replace that evidence.

## Delegate a self-contained task

Ask the model to start a subagent with paths, constraints, and an expected result:

> Ask one subagent to inspect the parser tests and another to review error
> handling. Have both report findings without editing files.

Children start without the parent's conversation context. A parent can have at
most 20 active children; children cannot start more children. They may execute
locally or on a [remote machine](remote.md), including a qualified SSH worker
such as `ssh:build`. Remote delegation does not copy files or credentials.

You can request a provider, model, and effort. Omitted choices use the executing
server's Work defaults, independently of the parent's selection. The model can
list destination choices through the `subagent` tool's `models` action.

Results arrive at safe turn boundaries or can continue an idle parent. Child
approvals in ask mode, and coordination approvals in any mode, surface through
the parent. A parent and its children form a task tree: they can read and
message each other without approval through the
[session tools](sessions.md#coordinate-sessions). Mail to a child never wakes it. Resume a child by its session
ID to inspect or steer it; the viewer also shows child conversations.

Waiting is optional. A timed-out or cancelled wait does not stop a child.
Detaching or interrupting the parent also leaves children running. Esc pauses
automatic result delivery. Ask the model to stop a child, or resume and interrupt
that child directly. After server recovery, automatic parent continuation waits
for new accepted user input.

## Configure background summaries and decisions

Ordinary root conversations have a persistent, tool-free companion that updates
their title, goal, summary, next step, and milestones. Human-edited metadata takes
precedence. These are model observations; use the session's actual events to
check failures, approvals, and completion. The companion cannot edit files or
instruct the working agent.

Configure **Background** in **Settings > Defaults** on the executing machine.
Its initial assignment is Codex `gpt-6-luna`, enabled, with 120 model calls per
hour. Memory consolidation shares this assignment and budget. External CLI
providers cannot perform this tool-free role.

Native agents can also call `decide`, `verify_claim`, and `rank_evidence` through
**Decisions**. Jev receives only supplied tool arguments; it cannot fetch files,
URLs, or the conversation. The agent must gather evidence first. Supplied text
goes to Typesafe. Claude Code sessions use their own tools instead.

Decisions tools, completion audits, and goal checks share an initial budget of
20 calls per hour. Invalid arguments do not spend budget; admitted failed
requests can. Tools do not grant permission or execute their judgments.
See [tools](tools.md).

`EV_ROUTINE_MODEL` overrides the Background model. `EV_JEV=on` or `off` overrides
Decisions availability. `EV_ROUTINES=off` disables Background and Decisions,
including goal audits. Credentials
are still required when a role is enabled. See [configuration](configuration.md).

## Keep reusable facts

Memory is enabled by default for the native agent loop. Ask the model to remember
a verified fact, such as: "Remember for this project that integration tests need
TZ=UTC." The viewer can add, edit, move, or forget facts and review proposals.

| Scope | Lifetime and sharing |
| --- | --- |
| Session | Recorded in this session; survives compaction |
| Project | Shared by repository identity across checkouts and tailnet synchronization |
| Machine | Kept on the executing machine |

SSH worker discovery does not synchronize memory. Project identity follows the
repository origin; treat project facts as shared information. Facts are limited
to 300 characters and five tags. Session scope holds at most 100 facts; project
and machine scopes hold at most 200 each.

Consolidation can merge duplicates and revise wording with recoverable history.
Background suggestions to forget facts or move them to a broader scope require
an accepted proposal.
Keep credentials and personal data out of memory. Secret-pattern checks are
incomplete. Recalled facts enter model context and go to the selected provider.

Session facts live in its event log; other scopes live under `$EV_STATE/memory/`.
Use ev to manage them rather than editing storage files. Claude Code uses its
own tools. Set `EV_MEMORY=off` or `"memory": false` in server settings, then
restart after active work finishes, to disable ev memory. Disabling does not
erase recorded facts or past provider requests.
