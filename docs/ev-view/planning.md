# Plan mode and implementation

Plan mode keeps design discussion separate from implementation. The shared draft
is an ordinary Markdown file at `.ev.local/plans/<session-id>.md`, relative to the
session directory. Entering mode does not create the file or start a turn.

## Review a saved proposal

1. Enter `/plan` (or `/plan on`) and send the design request.
2. Discuss consequential choices. The model drafts early, rereads human edits,
   and resolves material decisions before presenting the saved revision.
3. Open the document link to review or edit the draft. Save human edits before
   asking the model to revise or present it again.
4. When the idle session shows **Plan ready**, choose **Implement until verified**,
   or send `/plan implement` in the viewer or terminal. This enters Goal mode and
   continues implementation until verified or blocked.

Readiness is explicit: the native model calls `present_plan` after saving the
proposal. A file's existence or assistant prose alone does not mark it ready.
The progress-checklist `plan` tool remains separate from this document.
The viewer does not duplicate the document in a second preview card.

## Write a useful plan

Native planning guidance suggests an Objective (reason and outcome), Scope
(observable behavior and non-goals), Approach (decisions and rationale), and
Verification (observable acceptance criteria and checks), plus material risks or
assumptions. Combine or omit irrelevant sections. A WHEN/THEN scenario is optional;
put verification beside steps when sequencing matters. These are writing
conventions, not a required schema, parser, or external dependency.

## What implementation accepts

The action submits one typed input containing the exact saved version and text
reviewed by the client. The server checks that both still match the canonical
file and the presented proposal. One durable input record leaves Plan mode and
requests implementation in the same session. There is no intermediate mode-off
request. Later draft changes do not expand the accepted scope: the model must
compare the live draft and surface material divergence.

Implementation uses the full accepted text as the immutable initial goal objective
and accepts up to 16 KiB (UTF-8 bytes). Larger plans are refused before acceptance:
shorten and present the plan again. Nothing silently summarizes or truncates the
objective. Later explicit goal edits follow the existing goal policy; edits to
the plan file do not edit the goal.

Execution requires an available Decisions completion auditor. Choosing
implementation approves the accepted scope and starts the existing audited goal
loop. The model cannot enable the auditor. Execution uses the existing default
budget of eight audited turns, not an unlimited run. Uncertain audits, interruptions, errors, restart, or exhausted
budgets can pause the goal; inspect the feed and resolve blockers before resuming.
It does not raise provider budgets or change configuration or permissions.
Clear an existing paused goal before accepting a plan; verified or cleared goals
can be replaced. Working and auditing goals keep the Goal color and mode label
in the composer. Paused goals show **Goal paused** with the same styling; verified
or cleared goals return an empty composer to neutral.

Finish or resolve local messages, attachments, review comments, editor drafts,
pending saves, and uncertain save outcomes first. Implementation requires an
idle, open session with no pending queue or child results. Pause working or
auditing goals first. If another client controls the session, the viewer asks
for an explicit take-control confirmation.

A changed saved revision needs review and another presentation. A new message,
human draft save, explicit mode change, or failed/interrupted planning turn
clears readiness. External file changes are detected by saved-version checks;
use **Recheck** when changing the file outside ev. There is no background poller.

## Read the goal while it runs

Implementation leaves a compact goal header above the conversation. The title
is a display label; execution and verification still receive the full objective.
Pause or resume from the header. Its overflow menu opens verification history
and the current goal, or lets you edit or clear the goal.

**View accepted plan** opens the original accepted content and version, not the
current draft file. If an explicit goal edit changes scope, **Scope changed**
appears and the reader offers **View current goal** separately. Goals created
with `/goal` instead show **View goal**, without an accepted-plan claim.
**Open plan draft** in the overflow menu opens the editable file separately.

The read-only Markdown reader temporarily replaces the conversation area. It
scrolls independently and keeps the goal header and composer visible. Use
**Back to conversation** or Escape to return. The composer draft is preserved.
Long pause reasons and verdict history live in this bounded surface, not in
the pinned header. In short panes the timeline is temporarily hidden and the
composer editor scrolls within its available space; its text is not discarded.

## Retries, recovery, and permissions

A lost reply does not prove failure. Retry implementation with the retained input
identity and immutable attempted snapshot. The server deduplicates an exact
retry even after the file changes, mode exits, or auditor configuration changes;
reusing an ID for different content or a different goal choice conflicts. A
retained uncertain attempt keeps its exact original payload, including historical
non-goal handoffs. A definitive refusal releases the retained attempt; resolve the
indicated blocker before trying again. If the auditor is unavailable, configure it
before implementation. A changed plan still needs review and presentation. Nothing
retries a new request on its own.

Reconnect restores readiness from the event log. Restart remains conservative:
an accepted input that had not dispatched can be discarded during recovery,
and interrupted tools retain unknown outcomes. Acceptance is not a promise of
eventual execution. Check the feed before requesting work again.

Plan mode is guidance, not a sandbox or permission escalation. Implementation
keeps existing permissions and effect approvals. `/plan off` only leaves the
mode; it does not itself request implementation. The document remains available.
The terminal's bare `/plan` retains its toggle behavior; the viewer's bare
`/plan` enters mode.

## Runtime support

Explicit presentation is available in ev-owned native tool loops with native
canonical file access. Pod sessions and hosted Claude do not offer
`present_plan`; hosted Claude keeps its existing planning guidance and tools.
There is no provider bridge for this workflow. A proposal already presented in
a native loop can still be accepted after changing provider configuration:
implementation admission belongs to the session, not the model provider.
