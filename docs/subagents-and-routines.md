# Subagents and routines

Subagents run delegated tasks. Background companions summarize activity.
Workflows start sessions on a schedule or after an observed event.

## Delegate a task

Ask the model to start a subagent with a self-contained task, for example:

> Have one subagent inspect the parser tests and another review error handling.
> Ask both to report findings without editing files.

A child starts without the parent's conversation context. Include the relevant
paths, constraints, and expected result. At most twenty children can be active per
parent; children cannot create further subagents.

Children can run on the same server or a connected machine. Use `ev machines`
to inspect destinations. An SSH destination uses its qualified name, such as
`ssh:build`. Remote children use that server's directory, environment, provider
configuration, and credentials. Delegation does not copy the parent's files.

Ask for a provider, model, and effort when needed. Omitted selections use the
executing server's Work defaults, independently of the parent's selection.
The model can list that server's choices with the `subagent` tool's
`action=models`. Model suggestions are not an allowlist.

## Follow and stop children

`ev sessions` shows a child's parent. Resume a child by its ID to inspect or
steer it. The viewer also exposes child conversations beside the parent.
Results reach the parent at a safe turn boundary or cause a continuation when
it is idle. In ask mode, child approvals surface through the parent.

The model can optionally wait using `session` without `task`; starting a new
child uses `task` without `session`. Waiting is not required for automatic result
delivery. Wait feedback identifies the child's last-observed delegation status,
not verified current activity. A timeout or canceled wait does not stop the child;
the parent can continue independent work instead of repeatedly waiting.

Detaching or interrupting the parent does not stop the children. Esc pauses
automatic result delivery. To stop a child, ask the model to use the subagent
stop action, or resume the child and interrupt it there.

After server recovery, ev resumes observing children but waits for new accepted
user input before automatically delivering results and continuing the parent.

## Background summaries

Ordinary root conversations have a persistent, tool-free companion. It follows
recorded activity and maintains a title, goal, summary, next step, and milestones.
The inspector links milestones to source events when they are available.
Milestones capture substantial outcomes relative to your goal, consequential
decisions, discoveries that change the approach, and material blockers—not each
edit, test run, or review. Most updates change only the current summary; related
work becomes one milestone when its outcome is established. This guidance applies
to new observations; existing timeline entries are not automatically condensed.
Human-edited metadata takes precedence over generated wording.

These are model-generated observations. Check tool results and session status
for approvals, failures, and completion. The companion cannot edit files, call
tools, or send instructions to the working agent.

Configure **Settings > Defaults > Background** on the executing machine.
The initial assignment is Codex with `gpt-6-luna`, enabled, with a budget of
120 model calls per hour. Memory consolidation shares these settings.
Existing explicitly configured budgets are unchanged.
External CLI providers cannot run the tool-free background role.

`EV_ROUTINE_MODEL` overrides the Background model. `EV_ROUTINES=off` disables
Background and Decisions, including completion audits. It does not disable
user-created workflows.

## Create a workflow

In the viewer, open **Workflows > New workflow**. Choose the executing machine,
instructions, directory, model, and one trigger:

| Trigger | When it starts work |
| --- | --- |
| Schedule | Hourly, daily, weekdays, weekly, interval, cron, or a one-shot time |
| Session archived | A reviewed session has completed workspace cleanup |
| GitHub PR changed | Polling observes a tracked pull-request field change |
| Jira issue changed | Polling observes an update to an issue matching the JQL query |

Intervals must be at least five minutes. Supply a time zone for a scheduled
time. Archive triggers can filter labels or **Keep for learning**; sessions
created by workflows and their descendants do not retrigger archive workflows.
Archives that retain the workspace do not trigger them either.

Workflow sessions use `ask` permissions. Tool actions that need approval wait
for you. Scheduling work does not authorize publishing its results.
Definitions live in `$EV_STATE/routines.json` on the executing server. They run
while that server runs; the viewer can be closed. The server limits workflow
starts to 30 per hour, separately from Background's model-call budget.

Recent runs show source information and startup or polling errors. **Run now**
is available for scheduled workflows; event workflows need a matching event.

## External event sources

GitHub and Jira use read-only polling, not webhooks. Several changes between
polls can appear as one observation. Activation establishes which new changes
to observe; it does not process the whole existing archive.

For GitHub, install and authenticate `gh` on the executing machine:

```sh
gh auth login --hostname github.com
```

Choose `owner/repo` in the workflow. Tracked changes include title, body,
head/base branches and commits, draft status, and open/closed/merged state.
Reviews, comments, and check feeds are not triggers. The observation index is
bounded; an error preserves pending work so it can drain. Narrow the source
when it exceeds capacity.

For Jira, set `JIRA_HOST`, `JIRA_EMAIL`, and `JIRA_ACCESS_TOKEN` in the server's
environment. The host must be HTTPS with no path or embedded credentials.
Only issues that currently match the query are observed; an issue leaving the
query does not generate an event. Credentials stay on the server and are not
stored in the workflow definition.
