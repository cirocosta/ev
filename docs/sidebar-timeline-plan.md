# Sidebar milestone timeline

## Integrated design

PR #402 supplied persistent companion sessions before this timeline UI merged.
Use its root `observation` events, accepted label projection, stable milestone
IDs, source cursor, and continuing companion conversation. Do not add the
superseded stateless label call or a separate `timeline` event and cursor.
The companion's one response maintains summary and milestones together.
See [the companion plan](companion-plan.md) for ownership, recovery, and bounds.

## Display and navigation

The inspector keeps Goal, Summary, Timeline, and Plan distinct. The dedicated
timeline renderer shows four recent milestones, a continuous quiet rail,
neutral dots, local timestamps with full-time tooltips, wrapping text, and
hover chevrons for exact available sources. Expand older history on demand.
An AI-generation note identifies the timeline as observation, not an audit.

Read milestones from the accepted label used by the sidebar. Order by source
sequence after amendments and identify rows by host-assigned milestone ID:
several distinct milestones can cite one source. Reuse the transcript's exact
source index for input, visible message, and tool-result navigation. An
unavailable source has no click handler, pointer cursor, or hover chevron.
Preserve Goal precedence, stale-summary disclosure, and expansion state.

## Verification

Retain companion coverage for replay, bounded batches, failed calls, pending
publication, budget, lifecycle, and concurrency. Adapt timeline UI interaction
tests to observations and add narrow wrapping, expansion, unavailable-source,
amendment ordering, and shared-source identity cases. Add a benchmark for the
inspector in a long transcript; previous baseline numbers do not measure this
integrated fixture.

A failing regression showed that observation events extended interrupted turns
in recovery activity. Exclude observations from that activity tracker, as from
operational recency. Run Go race checks, portable Rust suites, formatting, and
the deterministic local companion demo. Native viewer tests and performance
cannot be verified on this Linux host because existing Apple framework links
prevent the viewer build. The user requested local checks only.

The images under `docs/images/ev-view-milestones*.png` are prior native visual
evidence from the original PR. They show seeded demo content generated through
the earlier backend; they do not verify this integrated backend or a production
shutdown fix. The current local demo verifies companion persistence and replay.
