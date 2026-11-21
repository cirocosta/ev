# How much of EV's feed can a guest actually see?

These six images are **offscreen stills rendered from the compiled React
viewer’s DOM and CSS**, using synthetic events and the same Plex fonts as
the running prototype. They are not Chrome/Safari screenshots or frame-rate
evidence. The runner couldn't capture a native browser in this VM. The
fixture mode drives the real decoder, reducer, and viewer; it doesn't read
a user session. Captions identify what is and is not projected from real EV.

## 1. Tool batch, collapsed

![A read-only turn with a closed three-action batch and a muted red failure count](feed-images/01-batch.webp)

Three adjacent generic statuses (search, file, command) in a turn fold into
one disclosure. The failing member is visible even when the group is closed.
The viewer groups adjacent rows; this is not the native journal's tool-group
identity or its metadata.

## 2. The same failure, expanded

![Expanded search/file/command outcomes, a synthetic failed command excerpt, and an inline diff](feed-images/02-expanded.webp)

The three outcomes are real guest wire types, supplied here by the fixture.
The command output and diff are **synthetic assistant-message excerpts**, not
structured shell output or a diff imported from the host. Code can be
selected and copied; raw terminal control isn't exposed.

## 3. Active draft

![The provisional assistant response is labeled Streaming](feed-images/03-draft.webp)

Provisional text has a stable ID and a separate live serial. It does not
advance the durable cursor. This is a protocol and UI witness, not real
model token projection from the EV host yet.

## 4. Durable replacement

![The final multiline response replaces the draft with no duplicate](feed-images/04-final.webp)

The durable update takes the same UI identity and replaces the draft once.

## 5. Paused history

![An older diff, earlier-activity control, a multiline note, and Jump to latest](feed-images/05-history.webp)

Reading can stay paused while the stream advances. The numbers within the
pictured note are fixture text. Separately, the real-TCP stale-cursor test
asserts mechanical row/offset restoration using deterministic DOM geometry.

## 6. Ended share

![Read-only viewer shows Sharing ended without the previous transcript](feed-images/06-ended.webp)

No transcript or reconnect control remains after an explicit terminal frame.

## Guest-to-native parity

| Native EV feed capability | Current guest status |
| --- | --- |
| User prompts and assistant prose | **Verified from a real EV session:** allowlisted durable text reaches the loopback Iroh native peer and React gateway. In the production path, approve a share scope without exposing private input origins. |
| Turn divider and assistant live text | **Shown with fixture frames.** Active-to-durable replacement and read position are tested. Native timestamps, model/effort, cost and timing details are not projected. |
| Shell, file, search and other tool phases | **Shown with fixture frames.** This is generic kind/status and local grouping, not native nested tool blocks. The actual host witness projects approved messages, not raw tools. |
| Terminal output, stderr, exit state, patches and structured test outcomes | **Presentation only** for text excerpts; no typed tool-detail provenance or host projection. A first typed slice can be opted-in summaries with real duration, phase and bounded safe output; fetch details on demand. |
| Image attachments and workspace artifacts | **Not implemented.** Later use share-specific asset references, opt-in and bounded; do not reuse raw owner blob IDs. |
| Tool input, approvals, file/terminal controls, prompts hidden from the owner feed, and private trace | **Not guest content.** Co-drive and actor attribution are separate work, not equivalent to opening the owner API. |

Useful native reference code: [row kinds], [group rendering], [tool metadata],
[output, diffs and tests], [turn headings], [attachments]. Build toward the
native feed's semantics and readability, not an owner-screen clone.

[row kinds]: https://github.com/cirocosta/ev/blob/23f477aac73d8429cec252b632abc1ea19621ab8/crates/ev-live/src/row/model.rs#L53-L98
[group rendering]: https://github.com/cirocosta/ev/blob/23f477aac73d8429cec252b632abc1ea19621ab8/crates/ev-desk/src/feed/paint/group.rs#L1-L9
[tool metadata]: https://github.com/cirocosta/ev/blob/23f477aac73d8429cec252b632abc1ea19621ab8/crates/ev-live/src/row/model.rs#L389-L410
[output, diffs and tests]: https://github.com/cirocosta/ev/blob/23f477aac73d8429cec252b632abc1ea19621ab8/crates/ev-desk/src/feed/paint/detail.rs#L1-L8
[turn headings]: https://github.com/cirocosta/ev/blob/23f477aac73d8429cec252b632abc1ea19621ab8/crates/ev-desk/src/feed/paint/turn.rs#L1-L12
[attachments]: https://github.com/cirocosta/ev/blob/23f477aac73d8429cec252b632abc1ea19621ab8/crates/ev-desk/src/feed/paint/attach.rs#L1-L9

## Reproduce

From `prototypes/session-share/web`, `npm ci && npm run build && npm test`.
Run `npm run preview`, then open the printed loopback URL with
`?scenario=expanded`. Other values: `batch`, `draft`, `final`, `history`,
and `ended`. The footer switches between scenarios. Only the fixture uses
the footer; it is not part of the guest product.

For the offline interactive HTML, run `node scripts/inline.mjs` and open
`dist/ev-session-viewer.html?scenario=expanded` in your browser. Run
`node scripts/export-gallery.mjs` to export the compiled DOM. The optional
offscreen render adapter is [here](web/scripts/render-gallery.py); requires
WeasyPrint 70, Pillow and Poppler, not production dependencies.
