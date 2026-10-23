# Planning and goals

Use Plan mode to develop a document before implementation. Use a goal to keep
a session working across turns toward an objective with completion auditing.

## Write a plan

In an idle session, enter:

```text
/plan
```

Then send the task you want to plan. Enabling the mode does not start a turn
or create a file. The model receives planning guidance and writes to:

```text
.ev.local/plans/SESSION_ID.md
```

The path is relative to the session's working directory on its executing
machine. The plan is an ordinary Markdown file. In the viewer, click its link
to open the editor. Saving edits does not send a message; tell the model when
you want it to read and discuss them.

Plan mode asks the model to research the repository, identify material
questions, and draft implementation and verification steps. It is guidance,
not a sandbox: tools and permission settings remain active.

When the plan is ready, enter `/plan off`, then ask the model to implement it.
`/plan on` returns to the same document. The mode and path survive reconnects
and server restarts.

Mode changes require an idle session with no pending input or child work.
Pause a working goal first. A fork starts in normal mode and does not copy the
plan file; its own Plan mode uses its own session ID.

The model's `plan` tool is a short progress checklist, separate from the plan
file. Add `.ev.local/` to your repository's ignore rules if you want the draft
to stay out of version control. ev does not change those rules for you.

## Configure goal auditing

Goals require Jev, the completion auditor provided through Typesafe:

1. On the executing machine, save a Typesafe key in **Settings > Providers**.
2. In **Settings > Defaults**, enable **Decisions** and select that connection.
3. Leave Plan mode before starting a goal.

Decisions is disabled by default. Its initial limit is 20 audits per hour.
`EV_JEV=on` or `off` overrides its enabled state; `EV_ROUTINES=off` disables it.
An enabled setting does not replace the required credentials.

## Run a goal

State an outcome that can be checked:

```text
/goal make TestAttach pass 20 consecutive runs
```

The goal starts work and continues across turns. The default budget is eight
turns. Jev evaluates completion independently of the working model's claim.
A verified result completes the goal; a stopped or failed turn, uncertain
auditor result, or exhausted budget pauses it.

```text
/goal pause
/goal resume
/goal clear
```

Resume requires Decisions to be available and Plan mode to be off. Existing
goals can still be paused or cleared when Decisions is disabled. Audit budget
exhaustion can also pause work; inspect the reported reason before resuming.

A goal does not grant new permissions. Actions still follow the session's
approval mode. Review actual tool output and test results when judging the
result; an auditor verdict is not a substitute for that evidence.
