# Compact activity and long replies

The transcript shows messages, tool calls, results, and session activity. Open a
tool card to inspect the work behind a summary. Shell output, file edits, browser
observations, and other tools have different presentations; read the actual result
when a summary does not explain a failure.

Two or more consecutive successful foreground commands can fold into one
command group; mixed tool groups still require four calls. Expand a group to
inspect each command. Command headers show the command directly, with the SSH
host retained when recognized. Running processes, failures, narration, approvals,
and visible polling boundaries remain separate. Polls absorbed into a process
surface do not split groups or appear in their counts; searching or opening the
original observations restores those boundaries. Recorded execution times appear beside
individual calls; a group shows its wall-clock span, not the sum of parallel
calls. Older results without usable timing metadata leave that value blank.

The latest top-level assistant answer starts expanded, including while streaming.
New answers stay open during the visit; they do not collapse answers already open.
Older replies and inline delegated replies start with a bounded preview. Choose
**View more** to read the rest or **View less** to collapse a reply. Explicit
choices survive live updates. Copy preserves the full original message. Opening a
block comment or navigating to a search result reveals the required content.
Session identity and session listings show readable facts; **Raw output** opens
the original response independently of **View more**. Click a delegated agent's
name to open its session, or use the chevron to expand its activity inline.
Agent labels stay on one bounded line with an ellipsis for long tasks. Hover the
label to see the full assignment, executing machine, and session ID.
The name also supports Enter and Space when focused.

Clicking the transcript pauses following. The compact **Latest** control stays
on the reading column's edge above the composer; activate it to resume following.

## Shell output

Each shell process has one terminal surface. Its original command appears once;
recorded `run`, `poll`, and `stop` observations append output there, including
observations in later turns. The viewer does not poll or execute commands on its
own. Output arrives at recorded observation boundaries, not as a live PTY.
Independent processes keep separate terminals.

The transcript is inline on a transparent background with a thin left rule and a
compact command/status header. Actions sit behind a menu rather than alongside
the output. There is no nested vertical scrolling, **Latest** control, or
terminal-specific follow behavior; use the conversation's scrolling to read.

The output preview is bounded to 12 lines and 1,600 UTF-8 bytes. Choose **Show
more** to expand to the retained 16 KiB tail, then **Show less** to restore the
preview. Expansion stays inline rather than opening a scrollable viewport.
Truncated or unavailable output is explicitly marked; a running observation is
labelled **Running when last observed**, not proof that it is still running.

In the menu, **Copy transcript** copies the command and all available recorded
output, not just the preview or retained tail. **Original observations** exposes
the individual recorded tool calls and their results, with **Copy original
result** for the exact result text. Errors,
structured test results, and attachments remain visible as their own activity.
Search temporarily exposes original calls; evidence links to a poll reveal that
specific observation rather than silently redirecting to its command.

## Search the conversation

Press Cmd-F to open **Search this chat**. Type a term to search messages, review
text, and tool output in the current conversation. Press Enter to keep the search.
Search can find content inside folded turns and reveal the matching location.

With transcript focus, `/` also opens search. After committing a search, use `n`
for the next result and Shift-N for the previous result. Escape leaves search.
These transcript keys do not apply while typing in the message box.

Search is for the current conversation. Use Cmd-K to find a different session, or
Cmd-P to find a workspace file.

## Inspect diagrams and leave feedback

Click a rendered Mermaid or SVG diagram in chat to inspect it in a window-sized
preview. Choose **Close**, press Escape or Space, or click the backdrop to return
to the same reading position and draft. **Source** switches to the original text
without opening the preview. Preparing or failed SVGs are not clickable.

To leave feedback, use a comment control beside supported transcript content or a
diff location. Save the comment as a draft, then send the review from the message
box. Text in the box becomes the review summary. Draft comments can be edited or
deleted before sending; saving a comment alone does not submit the review.

## Inspect images

The image, filename, and annotation controls share one opaque preview panel.
Choose **Arrow**, **Rectangle**, or a color to enter annotation directly.
**Apply** saves the marked image; **Cancel** returns to the original preview.
The preview remains scrollable in short windows.

## Reproduce the visual study

Launch a viewer built from this checkout with the `activity-demo` argument.
On macOS, pass it through the app bundle, for example:

```sh
open -n "$EV_VIEW_APP" --args activity-demo
```

Set `EV_VIEW_APP` to the private app bundle containing the branch build. Use
isolated `EV_HOME`, `EV_STATE`, and `CODEX_HOME` directories for preview work.
`EV_VIEW_THEME=light` or `EV_VIEW_THEME=dark` selects a palette for capture.

The study uses the production session and image-preview renderers with synthetic
events. No fixture command or delegated task executes. **Activity**, **Results**,
**Agent**, and **Image** navigate the sample states; **Replay** resets the event
stream. Recorded durations, session identities, and image content are illustrative
fixture data, not performance measurements or live customer data.

## Native captures

These are macOS window captures of the production renderers, not UI mockups.
Light captures use a 1120 by 900 point window; dark captures use a 680 by 900
point window. PNG resolution is twice the logical window size on this display.

| State | Capture |
| --- | --- |
| Compact activity and reading-column Latest | [Light](images/feed-activity/overview-light.png) |
| Expanded commands with individual timings | [Light](images/feed-activity/expanded-commands-light.png), [narrow dark](images/feed-activity/commands-narrow-dark.png) |
| Session identity and session list | [Light](images/feed-activity/session-results-light.png) |
| Delegated agent name opens its session | [Light](images/feed-activity/agent-name-light.png) |
| Delegated reply before expansion | [Light](images/feed-activity/agent-collapsed-light.png) |
| Delegated reply after expansion | [Light](images/feed-activity/agent-expanded-light.png) |
| Image preview with direct annotation entry | [Light](images/feed-activity/image-preview-light.png), [narrow dark](images/feed-activity/image-preview-narrow-dark.png) |
| Inline annotation toolbar | [Light](images/feed-activity/annotation-light.png), [narrow dark](images/feed-activity/annotation-narrow-dark.png) |
