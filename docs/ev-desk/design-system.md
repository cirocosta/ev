# Design system

The viewer uses one presentation system across chrome, pages and the feed.
Issue [#874](https://github.com/cirocosta/ev/issues/874) records its research,
adopted amendments and rollout. This page states the current working contract;
it does not claim every screen has completed adoption.

Numeric tokens live in `crates/ev-desk/src/theme.rs`. Shared controls live in
`chrome/controls.rs`, floating surfaces in `chrome/popup.rs`, and page layout
in `chrome/page_shell.rs`. Use those implementations when building a screen
or a [gallery specimen](component-gallery.md).

## Meaning before decoration

| Role | Meaning |
| --- | --- |
| Primary | Ink fill for the principal action in a region. |
| Attention | Amber for a state waiting on the reader and the action that answers it. |
| Selection | Neutral fill; keyboard selection in a list uses the row highlight. |
| Running | Neutral text and a spinner or dot. |
| Success / danger | Done, added and connected / failed, removed and destructive. |
| Blue | Navigation and keyboard focus. |
| Mode context | Plan violet, Goal teal, Question blue; context remains distinct from an attention action. |

The mode distinction follows the composer specimens reviewed in
[#916](https://github.com/cirocosta/ev/pull/916#issuecomment-6947545094).
A blue Question heading does not make a waiting-status badge or answer-submit
action blue. Disabled controls and informational notices do not imply attention.

`TEXT` and `TEXT_2` must meet 4.5:1 on their actual composited surface, including
selection and focus. A result count, configuration state, recovery instruction
or the only explanation of an input is necessary information: use readable ink.
`TEXT_3` has a 3:1 minimum and is reserved for disabled content, nonessential
placeholders, line numbers and redundant metadata; it is not a general-purpose
style for anything small or secondary.

For a PR that changes visible Desk behavior, attach screenshots of the running
UI to the PR. For layout transitions, capture before, during and after with
the same viewport, appearance and input. Include the widths and appearances
affected by the change, alongside the geometry or interaction assertions.

## Layout and type

- Anchor the conversation and new-session input at a constant bottom inset.
  Place help, context, attachments, errors and actions above it. Wrap long
  feedback and let it scroll within a bounded height. Open menus above the
  field or as overlays. Only the field's own multiline growth changes its
  height. Window diagnostics must leave pane geometry and input targets intact.

- Use `space` in `theme.rs` for authored padding and gaps. The scale is
  0, 2, 4, 8, 12, 16, 24, 32 and 48 points. Use the named height, radius,
  icon and type roles for their own dimensions. Use one density throughout.
- Align text and icons to the region's text edges. Fills bleed beyond those
  edges; reserve enough gutter for their paint and hit bounds at narrow widths.
- Express hierarchy with grouping, whitespace and type before adding lines.
  Borders identify inputs and floating surfaces; ordinary buttons use the
  shared filled or ghost treatments.
- Derive nested radii from their container and inset. Use the same type role
  for the same job, rather than inheriting old fractional line heights.
- Document optical exceptions at their point of use. Preserve editor cell
  and terminal grid geometry where font metrics determine it.

Preserve the current Files and Details workflows and editing affordances while
finishing presentation consistency. The original issue's alternative workflow
layouts are superseded for this rollout by the owner's scope decision.

## Interaction

Keyboard focus is visible independently of the caret. Ordinary boxed fields use
`controls::field_edge`; validation and mode context keep their explicit treatment.
Keyboard-focused buttons use the shared ring; a pointer click does not add a
keyboard ring, and a whole feed, editor, terminal or tree does not get one.

Specimens retain their local input state. A redraw, appearance change or
background specimen must not steal focus. Forced rest/hover/pressed/disabled
examples are appearance references, labeled separately from live interactions.

## Evidence for a migration

Compare the same fixture and viewport before and after, in light and dark.
Exercise the affected narrow layout, long content, keyboard and pointer
operation, selected plus focused state, errors, and focus with the caret off.
Use representative integrations rather than repeat every shared-control
permutation on every screen.

Use [layout dumps and guides](measure.md#measuring-layout) alongside native
captures. `scripts/desk-layout.py scale` surfaces declared padding and gaps
for review. `all` reports measured distances separately. Inspect flagged
values in context, including documented optical adjustments and viewport
insets. Verify contrast and interaction with their own checks.

Retain drafts and resource ownership, and preserve edit/save/cancel and stale
response handling. Verify affected allocation bounds and idle behavior. Use
matched release workloads and visible continuous-input cadence for performance;
shared-computer timings do not prove the refresh-rate target. Keep failures
visible and leave budgets unchanged.

Native assistive-technology exposure is a separate product requirement. The
visual gallery and internal keyboard behavior do not establish accessible
control roles, values or actions.
