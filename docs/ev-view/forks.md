# Forks

A fork is an independent continuation of a session from a recorded message.
Use one to explore a different approach without sending new input to the
origin, the session it came from. Read [Feed](feed.md) and
[Composer](composer.md) first for the session display and message input.

## Mental model

The ev server creates a separate session with the origin's recorded context
through the chosen message. The fork shares the origin's working directory:
it does not copy or roll back files. Changes either session makes to those
files affect both sessions.

The fork starts as a root session with no parent. It does not inherit the
origin's managed workspace (an ev-provisioned Git checkout), volume (a
server-owned directory), or pod (an isolated place for tools to run), even
though it uses the same working directory. Delegations and mail (messages
between sessions), goals and plans from [Plan mode](planning.md), voice
records, and workspace lifecycle records are not copied. A fork does not
take over child sessions; see [Subagents](../subagents.md).

The server settles unfinished work in the copied context. It records open
tool calls as interrupted with unknown outcomes, ends any open model turn
(the cycle from model input to final reply) as interrupted, and discards
queued inputs. This does not stop work in the origin or undo effects it
already made.

The fork appears as an independent sidebar session, initially titled
**Fork of \<origin title>**. Renaming the origin later does not rename the
fork. See [Workspace](workspace.md) for sidebar and column behavior.

`fork_events` and `rewrite_fork_header` in
[lifecycle.rs](../../crates/ev-session/src/lifecycle.rs) define what the
fork inherits and drops.

## Create a fork

Choose between an idle continuation from a specific message and a
continuation with an optional first prompt:

- Hover over a recorded top-level user or assistant message in the feed,
  then select its fork icon. The tooltip reads **Fork from here: a new
  conversation through this message. Files stay shared.** This creates an
  `idle` fork through that message. Tool calls and child-session messages
  have no fork icon. The control remains visible while creation is pending.
- Use `/fork` to enter **Fork mode**, which routes the composer's next
  submission to a new fork rather than the origin. It fixes the boundary
  at the last recorded top-level user or assistant message when you enter
  the mode, even if the origin continues. See
  [Slash commands](commands.md#slash-commands) for command entry.

Remove any unsent review comments before entering fork mode; they stay
with the origin. See [Comments](feed.md#comments) for review comment drafts.
You can edit the optional first prompt and attach images in the composer.
The trimmed prompt has a ceiling of 1 MiB. Every selected image
must finish uploading successfully or be removed before creation. When
either check fails, the viewer sends no fork request or first input.
Attachments upload to the origin before fork submission; see
[Documents](documents.md) for image upload preparation.

Press Enter with the default key bindings, or select **Create fork**, to
submit. With neither a prompt nor images, the fork stays `idle`: creation
adds no user message and does not ask the model to continue.

To leave fork mode before submission, press Escape or select the close icon
on the **Fork mode** chip. Your text remains a draft. You cannot leave the
mode while creation is pending. If a failure leaves it unclear whether
the server created the fork, for example if the connection drops before a
reply arrives, leaving fork mode keeps the request for recovery. It does
not cancel a fork that may exist.

For both entry paths, the viewer first saves a fork intent: the pending
request, including the ID it picks for the new session (the request
identity). Then it sends the fork request and any first input.
The diagram omits attachment preparation and uploads to the origin:

```mermaid
sequenceDiagram
    actor Reader
    participant Viewer
    participant Store as Local recovery store
    participant Server as ev server
    alt Fork from a specific message
        Reader->>Viewer: Hover a message and select its fork icon
        Viewer->>Viewer: Fix the boundary at that message
    else Fork with an optional first prompt
        Reader->>Viewer: Enter /fork
        Viewer->>Viewer: Enter Fork mode with a fixed boundary
        Reader->>Viewer: Edit the prompt, then press Enter or select Create fork
    end
    Viewer->>Store: Save the fork intent and request identity
    Store-->>Viewer: Saved
    Viewer->>Server: POST /v1/sessions/{id}/forks
    Server-->>Viewer: New session
    opt First prompt or images
        Viewer->>Server: Copy selected images, then submit input to the fork
    end
    Viewer->>Viewer: Open the fork without changing focus
```

When creation completes, the fork's placement depends on whether the origin
is still open in the workbench (the viewer's columns and tabs). An origin
counts as open when its session, file, or terminal tab is open, or when it
appears in a context dock, a bounded session preview. In that case, a
message-icon fork opens in the column to the origin's right, creating that
column if needed. A `/fork` result opens in the origin's context dock.
Otherwise, the fork opens as a tab and appears in the sidebar. Completion
preserves your current focus.

`fork_button` in [forking.rs](../../crates/ev-view/src/session/forking.rs)
and `open_fork_composer` in
[fork_composer.rs](../../crates/ev-view/src/session/fork_composer.rs)
implement the two entry paths. Placement follows `CompanionCreated` in
[open.rs](../../crates/ev-view/src/root/open.rs).

## Retry and recover

Each saved fork intent records the origin, message boundary, request
identity, first prompt, and image references. These records live in
`view-fork-intents/` beside the local socket, in the ev state directory:
`$EV_STATE`, or `~/.local/state/ev` when it is unset or empty.
See
[What the viewer stores locally](architecture.md#what-the-viewer-stores-locally)
for the local persistence boundary.

If creation is interrupted, the viewer does not resend the request
automatically. Open **File** > **Recovery Drafts**:

- Select **Retry opening fork** for a request from a message icon.
- Select **Recover fork prompt** for a composer request, then review it and
  select **Retry saved fork** in the composer.

For a failed message-icon request in an open session, select that message's
fork icon again to retry. Retry uses the same request identity, so the
server returns the fork it may already have created instead of creating a
second one. If creation fails after the fork exists but before the origin
gets its **Created fork: \<title>** link (see
[Follow provenance](#follow-provenance)), retry adds that link when the
origin still exists.

A composer retry uses the original prompt, images, and request identity,
not later draft edits. New or changed draft text and images are not sent
to the fork. The fork receives its own copies of selected uploads before
the viewer submits the first input. On retry, the viewer skips images the
fork already accepted rather than reading them again from the origin.

`Intent` and `Attempt` in
[fork_intents.rs](../../crates/ev-view/src/fork_intents.rs) persist the
request; [fork_recovery.rs](../../crates/ev-view/src/root/fork_recovery.rs)
provides the recovery actions.

## Follow provenance

Provenance links connect a fork and its origin at the recorded boundary:

- **Created fork: \<title>** appears at the chosen origin message and opens
  the fork.
- **Forked from \<origin title>** appears after the fork's inherited context
  and opens the exact origin message. The viewer first loads the recorded
  events, then reveals that message instead of the saved scroll position.

Long titles truncate and expose their full text in a tooltip. Both links
support mouse and keyboard activation. They are durable notes in the
journal, the server's append-only record of a session, not model messages.
Renaming either session does not rewrite the titles in these notes.

Every fork also has a fork icon in its session bar, the strip of controls
along the top of the feed. Its tooltip reads **Forked conversation: open
the original. Both use the same files.** Select it to open the origin at
the fork message. This button works independently of whether the feed
contains provenance notes.

`note_card` in [drawing.rs](../../crates/ev-view/src/session/drawing.rs)
renders the feed links; `open_fork_source` in
[bar.rs](../../crates/ev-view/src/session/bar.rs) opens the origin from the
session bar.

## Pitfalls and invariants

- A fork is not a file snapshot or a separate checkout. Check shared-file
  effects before running a different approach in parallel with the origin.
- A valid message boundary does not guarantee server acceptance. The
  refusal conditions for `POST /forks` belong to
  [HTTP API routes](../http-api-routes.md).

Implementation: [lifecycle.rs](../../crates/ev-session/src/lifecycle.rs),
[sessions.rs](../../crates/ev-server/src/sessions.rs),
[forking.rs](../../crates/ev-view/src/session/forking.rs),
[fork_composer.rs](../../crates/ev-view/src/session/fork_composer.rs),
[drawing.rs](../../crates/ev-view/src/session/drawing.rs),
[bar.rs](../../crates/ev-view/src/session/bar.rs),
[fork_intents.rs](../../crates/ev-view/src/fork_intents.rs), and
[fork_recovery.rs](../../crates/ev-view/src/root/fork_recovery.rs).
