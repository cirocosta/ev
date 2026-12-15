# Forks

A fork starts a new session with the conversation through a message you
choose. Use it to try a different approach or ask a side question.

**Both sessions work in the same directory.** File changes are visible to
both. Create a separate checkout if you need to isolate your changes.

## Create a fork

Type `/fork` or `/fork <prompt>` in an open session's composer. The
border changes color and **Fork · Files stay shared** appears above the
field. Remove `/fork` to return to ordinary composing. Typing the command
does not change the origin's Plan or Goal state.

Press Enter once to fork from the latest recorded user or assistant
message visible to the viewer at submission. The origin keeps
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

If the reply is lost, [review the saved fork](#retry-and-recover)
before trying again.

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

The [managed workspace](../sessions.md), [volume](../volumes.md) or
[pod](../remote.md) still belongs to the origin. Forking does not transfer
its lifetime to the new session.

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

## When the server refuses

| Error | Cause |
| --- | --- |
| `pick a recorded message of this session to fork from` | The fork point is not a recorded message. |
| `fork workspace is unavailable; retain the archived history instead` | The origin's working directory no longer exists. |
| `a pod session's files live in its pod; close it, then fork it` | The origin is an open pod session. |
| `the source lost attachment ...; fork from an earlier message` | An image the conversation refers to is missing. |
| `fork attachments exceed 128 MB` | The images through that message are too large in total. |

A deleted origin cannot be forked.

## Find the origin

Each journal contains a note with the titles at fork time. These notes
are plain text. Look for the origin in the session list. The fork is a
top-level session even when the origin is a subagent.

## Retry and recover

The viewer saves the source, cut, target ID, first input ID, prompt, and
image bytes in `view-fork-intents/` under its state directory. If the
result is uncertain, choose **Review unresolved fork** and check the
session list. A lost reply can mean the fork or its first input already
exists.

- **Retry saved fork input** sends the original input ID, prompt, and
  images once the viewer has confirmed the target's identity. It leaves
  later composer edits out of the retry.
- **Restore saved draft** puts a saved prompt and its images in the
  original session's empty composer. Select the same live session first.
  Review the text and retry each image before sending. Restoring alone
  sends nothing.
- **Discard saved fork** removes the local request and staged images.
  Retry or remove any restored images first. The original draft and any
  fork already created on the server stay in place.

In the terminal, an unconfirmed `/fork` can be retried with the original
prompt. Use `/resume TARGET` to inspect the target before sending if its
identity could not be verified. `/fork --forget` abandons the local retry;
the earlier fork may still exist. The original prompt remains in the draft
or history for review if it cannot be sent safely after replay.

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
