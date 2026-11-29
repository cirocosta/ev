# Forks

A fork is a new session that continues independently from a recorded
message of another session. A session is one unit of agent work that the
ev server owns; the session a fork comes from is its origin. Fork when
you want to try a different approach, or ask a side question, without
adding anything to the origin's conversation.

The smallest example, in the viewer (ev's macOS desktop app): hover one
of your messages or one of the model's answers in the
[feed](feed.md), and click the fork icon beside the copy icon. A new idle
session opens that holds the conversation through that message.

**A fork copies the conversation, not the files. The fork works in the
origin's working directory, so a file change made by either session is
seen by both. A fork is not a snapshot, a branch, or a separate
checkout.**

## In ev-desk

Type `/fork` or `/fork <prompt>` in an open session's composer. The
border changes color and **Fork · Files stay shared** appears above the
field. Remove `/fork` to return to ordinary composing. Typing the command
does not change the origin's Plan or Goal state.

Press Enter once to fork from the latest recorded user or assistant
message that the viewer knows about at submission. The origin keeps
running under its existing controller. Bare `/fork` creates an idle
session unless you attach images. Images alone start a first turn in the
fork. Wait for pending uploads, retry or remove failed images, and remove
unsent review comments before submitting. If there is no eligible recorded
message yet, the viewer keeps your draft and sends nothing.

To fork from an earlier point, hover a message and click its fork icon.
On an answer it cuts after that answer; on a prompt it cuts after the
prompt's turn, as far as it has run. The fork starts idle, and the
composer's draft stays where it is.

The fork opens in the pane immediately to the right of the origin pane.
The viewer adds a pane if needed. Keyboard focus stays where it is. If
you already moved focus into the right pane, the new tab opens in the
background. If the origin pane closed, the fork opens as a background tab
in the current pane. Retrying does not move an already open fork.

If the viewer cannot confirm creation, reopen the origin tab and click
**Retry saved fork**. If creation succeeded but the first input was not
confirmed, the target tab is available and the origin offers **Retry
saved fork input**. The buttons also appear after restarting the viewer.
Retry uses the saved cut, IDs, prompt, and exact image bytes; edits in the
composer are not sent by retry. Nothing retries on its own. The pending
records and staged bytes live in `view-fork-intents/` under the viewer's
state directory.

The instructions below describe the older ev-view interface. In ev-desk,
the Recovery Drafts panel is not built.

## What is copied and what is shared

The server builds the fork's journal (the append-only record of a
session) from the origin's events up to and including the message you
chose.

| | In the fork |
| --- | --- |
| Messages, tool calls, and results through the chosen message | Copied |
| Images attached to those messages | Copied, up to 128 MB in total |
| Instructions and skills the origin started with | Copied |
| Provider, model, effort, and permission settings | Copied |
| Project the origin belonged to at that message | Kept |
| Session-level memory facts recorded in the conversation | Copied and assigned to the fork |
| Working directory and its files | Shared with the origin |
| Goal and Plan mode state ([Plan mode](planning.md)) | Not copied |
| Delegations to child sessions and their approvals ([Subagents](../subagents.md)) | Not copied; the fork has no children |
| Notes exchanged with other sessions | Not copied |
| Voice records | Not copied |
| Managed workspace, volume, and pod of the origin | Not inherited; the origin keeps them |
| Parent session | None: a fork is a top-level session |

A fork of a subagent takes the current project of its outermost local
parent. If that ancestry is missing or reaches another server, the fork
is unassigned. Later moves of the parent do not move the independent fork.

A managed workspace is a Git checkout that the server created for one
session; no current command creates one ([Sessions](../sessions.md)). A
volume is a server-owned session directory ([Volumes](../volumes.md)),
and a pod is a container that runs a session's tools
([Remote work](../remote.md)). The fork still uses the same directory path,
but the origin remains the owner of these.

If the chosen message falls in the middle of work, the server closes that
work in the copy only:

- A tool call without a result is recorded as failed, with the text
  `Historical call interrupted at fork; its outcome is unknown. Source
  side effects are not owned by this session.`
- An open turn ends as `interrupted`. A turn runs from the input the
  model receives to its final reply.
- Queued inputs are discarded.

None of this touches the origin: its turn keeps running, and effects it
already had are not undone.

The fork's title starts as **Fork of** followed by the origin's title at
that moment. Renaming either session later does not change the other.

## Create a fork

There are two ways. Both fork from a message of yours or an answer of
the model in the main conversation. Tool calls, and messages inside a
child session's steps, have no fork control.

### From a message

Hover the message and click the fork icon. Its tooltip reads **Fork from
here: a new conversation through this message. Files stay shared.** The
viewer creates an idle fork: it adds no message and starts no turn.

### With a first prompt

1. Type `/fork` in the [Composer](composer.md), optionally followed by a
   prompt, and press Enter. The composer enters **Fork mode**. The fork
   point is the last message of yours or of the model at that moment,
   even if the origin continues afterwards.
2. Edit the prompt and attach images if you want. The placeholder reads
   **Optional first prompt for the fork**, and the model and effort
   pickers are replaced by **Inherited session settings**.
3. Press Enter or click **Create fork**. The viewer creates the fork,
   copies the attached images to it, and sends the prompt as the fork's
   first message. With no prompt and no images, the fork stays idle.

Before you start, remove any unsent review comments: the viewer answers
`Remove review comments before forking. They remain with this session.`
A prompt is limited to 1 MiB, and every attached image must have finished
uploading. `/fork` in a session with no recorded message answers `Nothing
to fork from yet`.

To leave Fork mode without creating anything, press Esc or click the
close mark on the **Fork mode** chip. Your text stays in the field as an
ordinary draft. While Fork mode is on, **Stop source** still stops the
origin's turn.

### Where the fork opens

| Origin | Fork from a message | Fork from `/fork` |
| --- | --- | --- |
| Open in the workbench (the viewer's columns and tabs) | Opens in the column to the right of the origin, adding a column if needed | Opens in the origin's context dock, a preview beside the origin |
| Not open | Opens as a tab | Opens as a tab |

Creating a fork does not move your focus. See
[Workspace](workspace.md) for columns, tabs, and docks.

### When the server refuses

| Error | Cause |
| --- | --- |
| `pick a recorded message of this session to fork from` | The fork point is not a recorded message. |
| `fork workspace is unavailable; retain the archived history instead` | The origin's working directory no longer exists. |
| `a pod session's files live in its pod; close it, then fork it` | The origin is an open pod session. |
| `the source lost attachment ...; fork from an earlier message` | An image the conversation refers to is missing. |
| `fork attachments exceed 128 MB` | The images through that message are too large in total. |

A deleted origin cannot be forked.

## Follow a fork back to its origin

Each side records a link to the other:

- In the origin, **Created fork:** and the fork's title appears as a note
  where the fork was made. Click it to open the fork.
- In the fork, **Forked from** and the origin's title appears after the
  copied conversation. Click it to open the origin, scrolled to the
  message you forked from. If that message is gone, the viewer says `The
  linked message is no longer available in this session.`
- A fork's session bar, the strip above the feed, has a fork icon with
  the tooltip **Forked conversation: open the original. Both use the
  same files.** It opens the origin at the same message.

These links are notes in each journal, not messages to the model. They
keep the titles from the time of the fork.

In the sidebar a fork is its own top-level session. It is not nested
under its origin the way a child session is nested under its parent.

## Retry and recover

A fork request can fail in a way that leaves the outcome unknown, for
example when the connection drops before the reply arrives. The viewer
never sends a second request on its own, and it never creates a
duplicate: it chooses the new session's ID before it sends, saves that
pending request to disk, and reuses the same ID on a retry. The server
answers a repeated request with the fork it already made.

```mermaid
sequenceDiagram
    participant V as Viewer
    participant D as Pending request on disk
    participant S as ev server
    V->>D: save origin, message, new session ID, prompt
    V->>S: create fork with that ID
    S-->>V: fork session
    V->>S: copy images, send first prompt
    V->>D: clear
```

How to retry:

- Fork from a message: click the same message's fork icon again.
- Fork mode: the button reads **Retry saved fork**. It sends the prompt
  and images as they were when you first submitted; later edits stay in
  the field as a draft and are not sent. **Open target session** opens
  the fork that may already exist.
- After you leave Fork mode or restart the viewer: the composer lists
  **Resume saved fork:** entries, and **File** > **Recovery Drafts**
  lists every pending fork with **Retry opening fork** (from a message)
  or **Recover fork prompt** (from Fork mode).

In Fork mode, a refusal that proves that no fork was made (`invalid`,
`not_found`, or `forbidden`) clears the pending request on a first
attempt, and you can edit and submit again.

Pending requests are files in `view-fork-intents/` in ev's state
directory, beside the local server's socket. If another viewer finished
or removed a request, a retry reports that it is no longer pending.

## For contributors

- [fork_ops.rs](../../crates/ev-desk/src/fork_ops.rs): the ev-desk
  outbox, creation checkpoint, explicit retry and pane placement.
- [lifecycle.rs](../../crates/ev-session/src/lifecycle.rs): `Manager::fork`
  with `fork_events` (which events are copied), `finish_fork` (closing
  open work), and `rewrite_fork_header` (what the new session's header
  keeps and drops).
- [sessions.rs](../../crates/ev-server/src/sessions.rs): the
  `POST /v1/sessions/{id}/forks` handler; see
  [HTTP API routes](../http-api-routes.md).
- [forking.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/forking.rs): the fork
  icon and the fork from a message.
- [fork_composer.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/fork_composer.rs):
  Fork mode, its retry rules, and image transfer.
- [fork_intents.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/fork_intents.rs): the
  pending requests on disk;
  [fork_recovery.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/fork_recovery.rs): the
  Recovery Drafts rows.
- [open.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/root/open.rs): where a created fork
  opens. The provenance links are drawn in
  [drawing.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/drawing.rs) and
  [bar.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/bar.rs).
