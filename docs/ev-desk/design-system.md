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

## Layout and type

- Use the named spacing, height, radius, icon and type roles in `theme.rs`.
  One density keeps component behavior and comparisons predictable.
- Align text and icons to the region's text edges. Fills bleed beyond those
  edges; reserve enough gutter for their paint and hit bounds at narrow widths.
- Express hierarchy with grouping, whitespace and type before adding lines.
  Borders identify inputs and floating surfaces; ordinary buttons use the
  shared filled or ghost treatments.
- Derive nested radii from their container and inset. Use the same type role
  for the same job, rather than inheriting old fractional line heights.
- Document optical exceptions where they are made. Editor cells, terminal
  grids and derived viewport geometry are not arbitrary spacing violations.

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

Use the existing layout dumps, guides and `scripts/desk-layout.py` alongside
actual native captures. Geometry, contrast tests and token counts each prove
different things; none replaces interaction checks.

Retain drafts and resource ownership, and preserve edit/save/cancel and stale
response handling. Verify affected allocation bounds and idle behavior. Use
matched release workloads and visible continuous-input cadence for performance;
shared-computer timings do not prove the refresh-rate target. Keep failures
visible and leave budgets unchanged.

Native assistive-technology exposure is a separate product requirement. The
visual gallery and internal keyboard behavior do not establish accessible
control roles, values or actions.
