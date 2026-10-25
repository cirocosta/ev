# Compact activity and long replies

Four or more consecutive successful foreground shell calls can fold into one
command group. Expand it to inspect each command. Running processes, failures,
and polling boundaries remain separate. Recorded execution times appear beside
individual calls; a group shows its wall-clock span, not the sum of parallel
calls. Older results without usable timing metadata leave that value blank.

Long assistant replies, including delegated replies and live responses, start
with a bounded preview. Choose **View more** to read the rest and **View less**
to return to the preview. Copy preserves the full original message. Opening a
block comment or navigating to a search result reveals the required content.
Session identity and session listings show readable facts; **Raw output** opens
the original response independently of **View more**. Click a delegated agent's
name to open its session, or use the chevron to expand its activity inline.
The name also supports Enter and Space when focused.

Clicking the transcript pauses following. The compact **Latest** control stays
on the reading column's edge above the composer; activate it to resume following.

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
