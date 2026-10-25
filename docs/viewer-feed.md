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
the original response independently of **View more**.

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
