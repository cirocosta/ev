---
name: interactive-mockups
description: >
  Build and iterate on high-fidelity, interactive HTML mockups of ev UI.
  Use when the user wants to explore a UX decision, compare layouts or
  try an interaction before implementation, especially in ev Assistant
  on macOS.
---

# Interactive mockups

Give the user a working scene they can judge in a few seconds. Open on the
moment that distinguishes the designs. For dictation, that was a half-written
email with the cursor visible and a phrase already in the preview. The first
click could finish the phrase. No setup or tour was required.

## Find the decision

- Read the request, screenshots and relevant app views, commands and state.
  Identify what changes, what stays put and who owns the data. Check any
  constraint that could change the choice, such as control of a remote session.
- Describe the decision in one sentence. Pick one realistic task that exposes
  the tradeoff. If comparing alternatives, vary the behavior or placement
  that matters. Give each a concrete name like **By the cursor**, **Above
  the Dock** or **Inline**. Start with your recommendation.
- Keep the same document, wording, selection, window size and point in the
  task across options. When the user picks a direction, refine that version.
  Preserve a way back to the previous study for comparison.

## Recreate enough of the product

Use the current app as the reference. In this repo, start with
`apps/macos/Sources/EvAssistant` for the Mac client or `crates/ev-desk` for
Desk. Measure a reference screenshot against the app's logical dimensions.
A 2x capture of a 726-point window should look right at 726 CSS pixels.
If no screenshot is available, use sizes and layout constraints from source.
Say which visual details you approximated.

- Match the window silhouette, toolbar, sidebar, reading width, text
  baselines, row density and insets before adding the feature. Compare a
  browser capture with the reference at the same scale when available.
- On Mac, use the system font, consistent small vector symbols, restrained
  separators and shadows, native selection colors and visible keyboard
  focus. Reuse the ev mark and local assets when appropriate. Check the
  active and inactive window treatments.
- Write plausible fictional content. Include the awkward case that reveals
  a design flaw, such as two sessions with the same title in different
  folders. Show the surrounding desktop and another app only when they
  explain placement, focus or ownership.
- Keep study controls outside the product. A slim segmented switch above
  the scene can compare options. A small strip below can switch scenarios,
  replay or reset. Put explanations behind an info button. The proposed
  product should still make sense if both strips are cropped away.

## Make the decision playable

Use the requested output folder. Otherwise use a task-specific folder
under `.ev.local/` after checking that Git ignores it, or a temporary folder
for a read-only checkout. Deliver standalone HTML that opens from disk.
Inline CSS, JS and SVG or embed local assets at build time. Use synthetic
data and simulate effects in the page. Label simulated inputs. A prototype
should never need real credentials, microphone access or changes to a user's
files, clipboard, settings or sessions.

- Use one scene and a small state model. Let query parameters select a
  variant and scenario, e.g. `?mode=cursor&case=slow`. Make the initial
  frame reproducible. Cancel old timers and pending callbacks on reset.
- Wire the controls a user will naturally try. Include the app's keyboard
  path, pointer equivalent, Escape, focus return and retry where relevant.
  Make unrelated decoration quiet. Avoid prominent inert buttons.
- Show what happens before, during and after the action. Include a failure
  that tests the proposal. For example, release to finish dictation, then
  press Escape while transcription is pending. Even a late result must
  leave the original selection untouched.
- Keep the user's anchor steady. Reserve space for changing text and
  indicators. Preserve drafts, scroll position and selection where the
  real design would. Use brief motion only to explain a change. Respect
  reduced motion and keep the information visible without animation.

## Check the rendered result

Open the **final file** in a browser. Exercise it with a pointer and keyboard.
Use browser automation when available. With Playwright, load the local file
URL, wait for fonts and the intended state, then capture the viewport.

1. Run the main task, cancellation, recovery and a second attempt. Switch
   variants mid-action. Verify the resulting text, focus and selection.
   Check for page errors and unexpected network requests.
2. Check a typical window, the narrowest supported window and a short
   viewport. Try light and dark appearances where applicable. Use long
   text. Ensure popovers stay on screen and controls remain reachable.
3. Compare bounding rectangles before and after a late update. For a
   near-cursor preview, check that the overlay stays still and clears the
   caret. For a sidebar move, check the visible message and its vertical
   offset. Inspect the PNGs yourself for clipping, crowding and contrast.
   Fix and recapture. Browser tests cannot establish native frame rates.

## Share the choice

Lead with the recommendation and the cost of that choice. Link the local
HTML and give one short interaction to try. For alternatives, show one
side-by-side PNG with short captions. Render the same scene at the same
scale for each option, cropping to the area that matters. For example,
load each query in an equal-sized frame on a scratch comparison page and
capture that page once. Keep the interactive file usable on its own.

Say which behaviors are simulated and which assumptions still need a native
check. If the user asked to see the design first, stop at the design choice
and ask one focused question before changing product code.
