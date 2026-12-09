# Parity: canvas and dictation

Drawing on images before you send them, and dictation into any app. How
to read the columns is in [Parity](parity.md). Paths are relative to
`crates/`.

`/draw` opens a blank canvas in an established session. Attach
drawing adds a PNG to that session's composer after upload. On a
transcript image, Annotate opens the same canvas and Attach copy puts a
new PNG in the composer that opened the preview. The pencil on a ready
composer image opens the canvas with Apply, which keeps the
chip in place until the new PNG is acknowledged. Dictation's
retained `ev-dictation` and `ev-voice` core includes the native capsule.
`ev-view dictation-preview`
now runs its synthetic states without activation, microphone, credentials,
hotkeys or typing. The ordinary viewer now installs the retained service and
applies successful settings reads and saves. Live microphone, permission and
external-app typing checks remain outstanding.

## Canvas

Choose Select (`v`) and click the ink of a mark. Delete or Backspace removes
it, and Undo restores its position among the other marks. Escape clears an
idle selection before closing the sheet.

The native arrow drag comparison used an M2 MacBook Air (`Mac14,2`, 8 GB,
macOS 15.6.1) with its 60 Hz display and a 1100x760 window. An optimized
probe delivered 2,000 synthetic pointer moves over eight seconds per run
and paired the oldest queued move in each frame with Metal's drawable
presentation time. The baseline was `e130ec2d` and the paced viewer was
`fd5e26f2`. The probe measures from its input queue to the display.

| Canvas | Queued move p95 before → paced | Queued move p99 before → paced |
| --- | --- | --- |
| Blank | 65.0 → 52.3 ms | 65.2 → 53.0 ms |
| 255 settled arrows | 65.1 → 52.2 ms | 65.5 → 52.9 ms |

All four runs sustained 60.00 fps. Presentation gaps were 16.667 ms at
p95 and p99 with zero missed refresh slots in the measured windows. The
driver test `changing_a_stroke_keeps_the_clock_alive_for_one_frame`
checks that the canvas stops requesting frames when movement stops.

On the same Mac and display, build `9dee7ad7` repeated the workload
with Arrow and Rectangle on a blank sheet and with 255 settled marks.
All four runs sustained 60.00 fps with 16.667 ms p95 and p99 gaps,
complete presentation timestamps and zero missed refresh slots. At
255 marks, oldest queued move to presentation was 52.24 / 52.91 ms
p95 / p99 for Arrow and 52.28 / 52.91 ms for Rectangle. The driver CPU
p95 was 0.21 ms for each. The probe timed injected input from its queue.

The same native workload used 255 large ellipses and a live ellipse.
The 1100x760 point window ran at 2x on the same M2 and 60 Hz display.
The overlapping fixture repeated 17 positions. The distributed fixture
used 255 distinct positions. Both kept 16,320 settled segments and 64
live segments before enabling the cache.

| Build and workload | Drawable gaps p95 / p99 | Missed slots | Oldest queued move p95 / p99 |
| --- | ---: | ---: | ---: |
| Vector `b5a1cfa8`, overlapping | 16.667 / 33.333 ms | 6 | 68.98 / 84.56 ms |
| Vector `b5a1cfa8`, distributed | 16.667 / 33.333 ms | 11 | 69.47 / 85.41 ms |
| Warm cache `4b2826e6`, overlapping | 16.667 / 16.667 ms | 0 | 52.46 / 52.67 ms |
| Warm cache `4b2826e6`, distributed | 16.667 / 16.667 ms | 0 | 52.07 / 52.74 ms |
| Cold cache `4b2826e6`, overlapping | 16.667 / 16.667 ms | 0 | 68.87 / 69.45 ms |
| Cold cache `4b2826e6`, distributed | 16.667 / 16.667 ms | 1 | 68.91 / 69.56 ms |

The cold runs began moving on the first settled vector frame and first
submitted the cache 234 and 250 ms after the seed events were dispatched.
All six runs had complete presentation timestamps. The two warm runs
held 60.00 fps. The cold runs reached 60.00 and 59.87 fps. Native
captures showed the same outline placement and coverage by eye. The
cache uses tiny-skia antialiasing and admits up to three million backing
pixels. The driver regression covers vector fallback and retiring the
image on backing-scale changes and close.

Build `a1f04328` repeated the 255-mark workload with Blue and Thick
selected through their presented controls. The two warm runs and one
cold run all held 60.00 fps with 16.667 ms p95 and p99 drawable gaps
and zero missed slots. Oldest queued move to presentation was
52.19–52.35 ms at p95 and 52.85–52.93 ms at p99. All three runs had
complete presentation timestamps.

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Clicking an unsent chip, or an image in the transcript, opens the canvas with the Arrow tool, red ink and the medium stroke | [Canvas: Tools](../ev-view/canvas.md#tools) | Implemented through the chip pencil and transcript preview’s Annotate | `annotating_a_ready_chip_preserves_it_on_refusal_and_replaces_it_on_retry`, `a_nested_attachment_fetches_from_the_child_and_attaches_a_copy_to_the_parent` | Native dark at 780x700 and light at 640x600 | In-place edits accept still PNG and JPEG |
| The pencil "Draw a canvas" in the composer footer opens a blank white sheet | [Canvas](../ev-view/canvas.md) | Implemented through `/draw` (`canvas.rs`, `canvas_ops.rs`) | `undo_and_escape_keep_an_unapplied_drawing_out_of_the_composer` | Native dark at 700x720 and light at 640x600 | The modal has Cancel and Attach drawing buttons and keeps the Undo shortcut |
| A blank sheet is two pixels per point of the space left, between 640 and 2048 pixels per side | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | In progress | `a_drawing_retries_upload_and_preserves_the_next_composer_draft` | Native dark at 700x720 | The sheet exports at 1024x640 and fits the window independently |
| Apply on an unsent chip replaces its image; Cancel leaves it | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Implemented through Apply | `annotating_a_ready_chip_preserves_it_on_refusal_and_replaces_it_on_retry`, `a_late_annotation_does_not_replace_the_attachment_a_send_locked`, `an_animated_png_cannot_be_replaced_with_one_frame` | Native light Escape and Cancel, dark refusal, Retry and restart | The chip keeps its position and display name. The new reference is saved after acknowledgment. The stored original stays intact |
| Apply on a transcript image adds a new chip with the marked copy; Cancel adds nothing; the original is never changed | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Implemented through Attach copy | `a_nested_attachment_fetches_from_the_child_and_attaches_a_copy_to_the_parent`, `archiving_the_destination_discards_a_pending_drawing` | Native dark upload refusal and Retry, light Undo and Cancel | The source belongs to its original session, including inline children. The copy is named `<stem>-annotated.png` and is attached to the pane that opened the preview |
| Apply on a blank sheet turns the `Canvas N` chip into the drawing; Cancel removes the chip | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Implemented through Attach drawing | `a_drawing_retries_upload_and_preserves_the_next_composer_draft`, `cancellation_wins_over_a_queued_upload_acknowledgment` | Native dark upload and retry | The ready `Drawing.png` chip appears after server acknowledgment. Cancel leaves the composer draft intact |
| Apply flattens the marks and uploads the image to the session's server; no file is written on the Mac | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Implemented for blank drawings, transcript copies and chip replacements | `png_keeps_straight_source_pixels_and_paints_over_transparency`, driver checks of uploaded PNG pixels | Native original, copy and replacement verified against their stored SHA-256 | Export and thumbnail resizing run on the Hub worker. The viewer uploads the PNG bytes from memory |
| While composing a new session's first message the image stays in the viewer and uploads on send | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Missing | None | None | |
| Apply needs at least one mark; with none it closes like Cancel | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Implemented as a disabled Attach drawing button | `undo_and_escape_keep_an_unapplied_drawing_out_of_the_composer` | Native blank and post-undo states | |
| If the upload fails the canvas stays open with `Could not save the annotation: ...` and Apply can be clicked again | [Canvas: How the result is attached](../ev-view/canvas.md#how-the-result-is-attached) | Implemented | `a_drawing_retries_upload_and_preserves_the_next_composer_draft` | Native server refusal followed by Retry | The arrow stays visible and Retry uses the same PNG |
| The Select tool (`v`) selects, moves and resizes a mark by its corner handles | [Canvas: Tools](../ev-view/canvas.md#tools) | Select and Delete implemented | `selecting_ink_deletes_a_mark_and_undo_restores_its_order` | Native light and dark at 640x420 | Select hits the topmost stroke under the pointer and outlines the selected mark |
| Arrow (`a`), Rectangle (`r`), Ellipse (`e`) and Line (`l`) draw by a drag | [Canvas: Tools](../ev-view/canvas.md#tools) | Implemented in the shared toolbar | `canvas_shapes_use_the_same_geometry_in_preview_and_png`, `cached_marks_follow_backing_scale_undo_and_close` | Native light at 640x420 and dark Ellipse replacement at 640x420 | Click and the next drag keep their order within one input frame. The sheet keeps up to 256 marks |
| Freehand (`p`) draws a stroke by a drag | [Canvas: Tools](../ev-view/canvas.md#tools) | Implemented in the shared toolbar | `freehand_keeps_the_bend_on_preview_export_and_redo`, `freehand_cancels_a_live_stroke_on_capture_loss` | | Each stroke is one undo step. Preview and export clip the stroke to the sheet. Lost capture cancels the active stroke |
| Text (`t`) places a label where you click, then you type | [Canvas: Labels](../ev-view/canvas.md#labels) | Implemented as an editor on the sheet at the click (`canvas.rs` `declare_label`) | `the_text_tool_edits_a_label_in_place_and_enter_places_it_there`, `a_multiline_label_can_move_and_edit_as_separate_undo_steps` | Pose `canvas-label-light`, `canvas-label-dark` | The editor draws the text in the label's ink, size and font at the sheet's scale, wrapped and moved off the far edges as placing it will. A click on a label reopens it in place |
| Colors are red, blue, yellow, green, black; choosing a color or weight with a mark selected restyles it | [Canvas: Tools](../ev-view/canvas.md#tools) | Ten swatches in a popover set the next mark | `canvas_shapes_use_the_same_geometry_in_preview_and_png`, `cached_marks_follow_backing_scale_undo_and_close` | Native dark at 640x420, applied and reopened | Each mark keeps its brush through Undo, Redo and PNG export. Restyling selected marks remains open |
| Stroke weights Thin (`1`), Medium (`2`), Thick (`3`) are 2, 4, 8 image pixels wide and give labels of 16, 32, 64 | [Canvas: Tools](../ev-view/canvas.md#tools) | Thin 2.5, Medium 5, Thick 9 source pixels | `canvas_shapes_use_the_same_geometry_in_preview_and_png`, `cached_marks_follow_backing_scale_undo_and_close` | Native light at 640x420, keyboard focus and activation | Red Medium is the default. Tab and Enter reach and activate the style controls |
| Enter or Esc finishes a label; Backspace removes a character; an empty label leaves no mark; letter keys are text while typing | [Canvas: Labels](../ev-view/canvas.md#labels) | Implemented: Enter, Cmd-Enter, a click elsewhere on the image or another tool places it; Esc discards it | `the_text_tool_edits_a_label_in_place_and_enter_places_it_there`, `escape_or_an_empty_label_places_nothing_and_a_click_elsewhere_places_it` | Pose `canvas-label-light` | Decided difference: Esc discards the label being typed rather than placing it. Shift-Enter inserts a line break |
| A label is one line of at most 512 bytes; the Select tool moves and resizes it | [Canvas: Labels](../ev-view/canvas.md#labels) | Missing | None | None | |
| Cmd-Z or Ctrl-Z undoes; Cmd-Shift-Z or Ctrl-Shift-Z redoes; 512 undo steps are kept | [Canvas: Keys and gestures](../ev-view/canvas.md#keys-and-gestures) | Mac shortcuts shown in the canvas footer | `annotating_can_redo_until_a_new_arrow_is_drawn`, `keyboard_history_precedes_a_stroke_in_the_same_frame` | Native light and dark at 640x420 | A history shortcut applies before a later stroke in the same frame. A new edit clears Redo. Up to 256 marks and 256 undo steps are retained |
| Delete or Backspace removes the selected mark | [Canvas: Keys and gestures](../ev-view/canvas.md#keys-and-gestures) | Implemented | `selecting_ink_deletes_a_mark_and_undo_restores_its_order`, `apply_keeps_a_selected_mark_when_a_later_delete_is_batched` | Native Backspace in light and Delete in dark | Undo restores the original stacking order and remains available after deleting the last mark |
| The wheel or trackpad zooms around the pointer from 0.25x to 8x; Space and drag pans; `0` or `f` fits | [Canvas: Keys and gestures](../ev-view/canvas.md#keys-and-gestures) | Missing | None | None | |
| Esc backs out one level: finishes a label, else abandons a stroke, else clears the selection, else closes the canvas | [Canvas: Keys and gestures](../ev-view/canvas.md#keys-and-gestures) | In progress (`Canvas::escape`) | `a_batched_draw_and_escape_do_not_interrupt_the_turn`, `cancellation_wins_over_a_queued_upload_acknowledgment`, `a_click_on_the_dim_around_the_canvas_is_escape` | None | Escape discards a label being typed, dismisses the brush popover, then cancels a live stroke or clears the selection before closing the sheet. A click on the dimmed window is the same Escape, as in the palette, the image preview and the delete dialog (`chrome::popup::backdrop`) |
| The canvas takes every key while open, so viewer shortcuts do not fire behind it | [Canvas: Keys and gestures](../ev-view/canvas.md#keys-and-gestures) | Desk key and text events stay in the modal (`canvas_ops.rs`, `app.rs`) | `a_batched_draw_and_escape_do_not_interrupt_the_turn` | Native light brush keyboard focus and activation | The controls keep toolkit focus inside the sheet |
| Limits: source image 8 MiB and 16 million pixels; longest side 2048 pixels, larger images scaled down first; exported PNG 8 MiB | [Canvas: Limits](../ev-view/canvas.md#limits) | Implemented (`canvas/export.rs`, `ev_raster::decode`) | Shared decoder limits and canvas export tests | None | The export uses the orientation and size shown in the canvas. Images too small for a mark explain why drawing is unavailable |
| Limits: 256 marks per image, 1024 points per freehand stroke, 24,000 drawn segments, smallest resized box 8 pixels | [Canvas: Limits](../ev-view/canvas.md#limits) | Mark and segment limits implemented | `freehand_scene_budget_returns_on_undo_and_is_used_again_on_redo`, `long_freehand_uses_the_settled_layer_when_its_backing_fits` | | Freehand holds up to 8192 of the segments. Point arrays are shared with history and export |
| At the segment limit: `This drawing is full. Remove a mark before adding another.` | [Canvas: Limits](../ev-view/canvas.md#limits) | Implemented as a status hint | `freehand_scene_budget_returns_on_undo_and_is_used_again_on_redo` | | Delete or undo a mark to draw another |
| An oversized source reports `Image exceeds 8 MiB; choose a smaller image` or `Image exceeds 16 million pixels; choose a smaller image` | [Canvas: Limits](../ev-view/canvas.md#limits) | Missing | None | None | |
| Marks are vectors until Apply; after it they are pixels, and reopening starts a new set on the flattened image | [Canvas: Limits](../ev-view/canvas.md#limits) | Implemented (`canvas.rs`, `canvas/export.rs`) | `canvas_shapes_use_the_same_geometry_in_preview_and_png` | Native dark 640x420, applied and reopened | Reopening loads the exported PNG as the base of a new drawing history |

## Dictation

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Dictation is off by default; Settings > General "Dictation: Off" becomes "Dictation: On" and Save turns it on | [Dictation](../ev-view/dictation.md) | Implemented (`ev-desk/src/dictation.rs`, `settings_ops.rs`) | interaction: `ev-desk/tests/desk/dictation.rs` startup, save, draft, failed-save and unchanged-value effects through the window; unit: settings ticket acceptance | None | The current UI says "System-wide dictation" and "Save changes". Probes exercise runtime effects without native services |
| Holding left Option then Space opens the microphone and remembers the focused app; speech is typed and revised as the service corrects | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Releasing Space or left Option stops the microphone and types the final transcript | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Esc while holding cancels and deletes what this dictation typed, if the same app still has focus | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| The hotkey needs left Option alone (not right Option, Command, Control, Shift or Fn); the tap swallows that Space press, its repeats and release; the hotkey is not in shortcut settings | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| ev types with synthetic key events, not the clipboard: one Backspace per character after the first difference, then the new tail; line breaks become single spaces | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Text goes only to the app focused at the press; if another app takes focus the dictation stops with `focus moved to another app; dictation stopped` and typed text stays | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Only one dictation runs at a time; a press during another is ignored; one dictation records at most 5 minutes | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| States run Idle, Starting, Listening, Transcribing; release or Esc before the microphone opens returns to Idle; an error returns to Idle after 3 seconds | [Dictation: How a dictation runs](../ev-view/dictation.md#how-a-dictation-runs) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| A menu bar microphone icon shows `Hold left Option + Space to dictate`, `Starting microphone...`, `Listening...`, `Transcribing...` or the error text | [Dictation: What you see and hear](../ev-view/dictation.md#what-you-see-and-hear) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| A capsule above the Dock on every Space shows the live waveform, dims while the microphone starts, stays 3 seconds after an error, ignores clicks and never takes focus | [Dictation: What you see and hear](../ev-view/dictation.md#what-you-see-and-hear) | In progress (`ev-desk/src/dictation.rs`, `ev-dictation/src/overlay/native.rs`) | unit: `ev-dictation/src/overlay.rs`; native fixture: `dictation-preview` checks visibility, foreground preservation, click-through and idle animation removal | screenshot read: `dictation-preview` Starting, Listening, waveform, Transcribing and Error presentation-layer captures at 84x32 points, scale 2 (no old capture) | The live viewer host is connected; live audio-driven rendering remains unchecked. Optional `dictation-preview --capture DIR` reads only the owned presentation layer, without screen capture |
| A short sound plays when listening starts, stops, and on an error | [Dictation: What you see and hear](../ev-view/dictation.md#what-you-see-and-hear) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Closing the last viewer window leaves dictation working; quitting ev stops it | [Dictation: What you see and hear](../ev-view/dictation.md#what-you-see-and-hear) | Implemented (`ev-desk/src/ops.rs`, `ev-host/src/mac/window.rs`) | interaction: `ev-desk/tests/desk/dictation.rs` close/reopen, instance retention, idle frames, protected edits and quit; unit: `ev-host/src/script_tests.rs` secure input balance | None | Script host proves lifecycle and ownership; native microphone continuity across close has not been exercised |
| The first time it is turned on macOS asks for Microphone and Accessibility; ev checks once a second for the Accessibility grant and installs the tap without a relaunch | [Dictation: Permissions](../ev-view/dictation.md#permissions) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Without the grants: `microphone access denied; allow ev in System Settings > Privacy & Security > Microphone`, `allow ev in System Settings > Privacy & Security > Accessibility` | [Dictation: Permissions](../ev-view/dictation.md#permissions) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| The `dictation` provider role of the viewer's machine picks the engine (`codex`); ev reads `~/.ev` and `~/.codex` and checks the role before it opens the microphone | [Dictation: Which provider transcribes](../ev-view/dictation.md#which-provider-transcribes) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | `EV_HOME` and `CODEX_HOME` are parsed (`ev-desk/src/paths.rs`) |
| If the setting is off at start no tap is created and no grant is asked; turning it off later leaves the tap installed but passing every event through unread | [Dictation: What leaves your machine](../ev-view/dictation.md#what-leaves-your-machine) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| The tap reads key codes and modifier flags only, never typed characters, and stores or sends nothing it reads | [Dictation: What leaves your machine](../ev-view/dictation.md#what-leaves-your-machine) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Audio is 16-bit mono PCM at 24 kHz, streamed over a WebSocket to `wss://chatgpt.com/backend-api/dictation/stream` with the Codex login token, asking for English | [Dictation: What leaves your machine](../ev-view/dictation.md#what-leaves-your-machine) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | Keep the privacy warning |
| The log `~/Library/Logs/ev-dictation.log` records state changes, errors and character counts, never the transcript; `EV_DICTATION_DEBUG` adds gestures and lengths | [Dictation: What leaves your machine](../ev-view/dictation.md#what-leaves-your-machine) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| A transcription error with no next step gets `; try again` appended | [Dictation: Troubleshooting](../ev-view/dictation.md#troubleshooting) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Messages for tap and microphone failures: `keyboard tap refused; grant Accessibility access`, `microphone needs permission in System Settings; restart ev and try again`, `microphone did not start; check microphone permission in System Settings and try again` | [Dictation: Troubleshooting](../ev-view/dictation.md#troubleshooting) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Messages for provider failures: `dictation requires the configured Codex subscription`, `dictation provider role is disabled`, `dictation requires complete Codex credentials; run codex login`, `dictation provider changed; restart dictation to use its new settings` | [Dictation: Troubleshooting](../ev-view/dictation.md#troubleshooting) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Messages for the connection: `dictation could not connect; check the network and try again`, `dictation did not finish in time; try again` (15 seconds), `dictation is already active; finish it and try again` | [Dictation: Troubleshooting](../ev-view/dictation.md#troubleshooting) | In progress (`ev-dictation`, `ev-voice`, `ev-provider`) | None | None | |
| Dictation is off when the saved switch is off | [Dictation: Troubleshooting](../ev-view/dictation.md#troubleshooting) | Implemented | interaction: `ev-desk/tests/desk/dictation.rs` | None | The persisted setting controls enablement. |
