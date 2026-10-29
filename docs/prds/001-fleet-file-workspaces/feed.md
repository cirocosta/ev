# Remaining feed visual-system contract

This carries the earlier audit into the execution plan. It does not reopen
already-delivered composer/count/agent decisions or pretend those changes
complete the visual audit. Native image provenance and the original detailed
audit remain in ignored `.agi.local/feed-style-review/` evidence.

## Finding-by-finding disposition

| Finding | Observed issue / reference                                           | Required disposition                                                             |
| ------- | -------------------------------------------------------------------- | -------------------------------------------------------------------------------- |
| H1      | Group and expanded member call can share one title edge              | One explicit ownership step for members, independent of call count               |
| H2      | Thinking header omits the normal mark slot                           | Reserve disclosure + mark slots consistently                                     |
| H3      | Completed edit header shifts into the diff rail                      | Keep header columns stable across pending/completed state                        |
| H4      | Child prose/tools accumulate different offsets                       | Separate narrative ownership from child activity header slots                    |
| H5      | Plan steps are a useful positive alignment reference                 | Preserve marker/title relationship while normalizing surrounding rows            |
| C1      | Aggregate call failures used amber versus individual danger          | Delivered in `a9672ffe`; preserve danger semantics                               |
| C2      | Long agent task was entirely link-blue                               | Delivered in `94c01714`; preserve short-ID-only navigation                       |
| C3      | Local raw/expand controls use link blue inconsistently               | Neutral local disclosures; blue only for actual navigation and documented cues   |
| T1      | Nested test-case text appears larger without a role distinction      | Define and apply activity/detail/narrative roles                                 |
| T2      | Child prose fades/shrinks while fixed Markdown headings stay large   | Depth through structure, not repeated shrinking/fading                           |
| T3      | Thinking displays raw Markdown syntax as plain text                  | Safe Markdown rendering with source-aware derived caching                        |
| B1      | Read raw output is filled while terminal/program evidence is not     | Native consistent-filled versus consistent-unfilled A/B, then shared policy      |
| B2      | Structured facts and raw output lack a coherent surface relationship | Decide by content role, not tool name                                            |
| D1      | Singular group labels were plural                                    | Delivered in `a9672ffe`; retain regression coverage                              |
| D2      | Failed/unfinished memory calls claimed successful completion         | Delivered in `a9672ffe`; retain mixed-outcome truthfulness                       |
| D3      | Generic group repeated the same tool-call inventory                  | Delivered in `a9672ffe`; preserve useful distinct breakdowns                     |
| D4      | Test tally could begin with a comma                                  | Delivered in `a9672ffe`; preserve self-contained text                            |
| D5      | Failed tests and failed calls were ambiguous                         | Delivered in `a9672ffe`; preserve explicit failed-call nouns                     |
| D6      | Read metadata repeated ranges/totals and mishandled empty reads      | Delivered in `a9672ffe`; count actual inclusive returned span                    |
| G1      | User reported a gap after editing a split question                   | Unreproduced; characterize real split/cache/scheduling transitions before fixing |

## Coordinate contract

Let G be the group-header origin inside the outer activity guide. Reserve a
14-point disclosure slot D, 20-point mark slot M, 20-point ownership step N and
12-point evidence interior P. A one-point border counts inside the inset, not
as an extra accidental pixel. Use shared constants/helpers where justified,
not a forest of one-off offsets.

| Role                         | Origin / alignment                |
| ---------------------------- | --------------------------------- |
| Group header title           | G + D + M                         |
| Member call header origin    | G + N                             |
| Member call title            | G + N + D + M                     |
| Call evidence rail           | Member call title                 |
| Call evidence text           | Rail + P                          |
| Agent child narrative        | Agent call title + N              |
| Child activity guide         | Child narrative edge              |
| Child activity header origin | Child narrative edge + N          |
| Child group title            | Child narrative edge + N + D + M  |
| Child member title           | Child narrative edge + 2N + D + M |
| Plan step marker             | Plan title edge                   |
| Plan step text               | Marker + M                        |

Do not add D+M twice by wrapping already-aligned bodies. Parent/child row
identity, folds and caches remain keyed by actual item ownership. Group member
nesting must not change when the call count crosses a grouping threshold.
Diff/test continuations keep their owning call's detail edge.

Narrow policy: keep disclosure, mark and critical failure state visible. Let
path/task summaries yield before metadata overlaps. If the minimum readable
header cannot fit, use a title-aligned continuation row, not smaller text or
overflow. A 24-point header is the minimum rhythm, not a height cap for genuine
wrapping. Measure local pane width, not the whole window.

## Typography, color and spacing

- Activity/meta/code: 12 points; detail: 13; narrative: 13.5, subject to native comparison.
- Use depth/rails/insets for ownership, not progressively faint child content.
- Review Markdown heading sizes in detail bodies; inherited text size alone does not normalize fixed headings.
- Meaningful small metadata uses a readable muted token, not decorative faint.
- Prior calculated light/dark contrast against ground: muted 4.64/6.12,
  faint 2.41/3.13, amber 3.61/7.93. These are token calculations, not a screen
  compliance audit. Check small amber text rather than recoloring unrelated UI.
- Use danger for failures, semantic added/removed for changes, established mode accents for modes.
- Blue identifies navigation, not "View more," raw/source/value, or other local disclosure.
- Preserve explicit Question/mode cues; do not confuse those with accidental link styling.
- Keep intentional narrative pauses: existing activity joins, prose returns and stream blocks have different roles. Do not globally flatten all spacing.
- Preserve default folding and one-shot Jump to latest semantics.

## Evidence surfaces: decision protocol

Compare the same raw read, program source/value and terminal evidence with one
consistent low-contrast fill and one consistent unfilled rail. Use identical
fixtures, folds, scroll anchors, theme, dimensions and focus at wide/narrow
sizes. Choose one shared raw-evidence treatment after native inspection.

Keep these distinct by role: authored Markdown fences, user bubbles, actionable
approval/question surfaces, structured fact groups and semantic diff fills.
Inconsistent old styling is evidence of inconsistency, not proof that every
fill must be removed. State the A/B decision and rejected alternative in the
evidence record before implementing broad surface changes.

## Thinking Markdown

Supported visible content: headings, paragraphs, emphasis/strong, inline code,
lists/nested lists, block quotes, fenced code, tables and links. Keep capture
limit, interruption and duration/status cues. Source text remains recoverable
exactly, including syntax that does not appear literally in the formatted view.

Use a stable full parent/child item key and a source-content revision/cache.
Refresh formatted content on append and refresh presentation on end,
interruption/truncation. Do not reuse the immutable message cache blindly or
reparse unchanged closed traces during unrelated session updates. Do not force
a new parse merely because an unchanged source gained a completion flag.
Bound cache lifetime and large-trace work to retained/transcript state.

Reuse shared Markdown parsing/inline/selection primitives without inheriting
automatic resource behavior. Thinking images, SVG and Mermaid stay selectable
source or explicit opt-in content; opening thinking must not start remote
fetches or expensive rich rendering implicitly. Links retain safe navigation.

Regression cases: growth while open, growth while closed, finalization,
interruption, truncation, independent parent/child selection, exact source
copy, disclosure persistence and paused-reader stability through reflow.
A one-shot Jump to latest must not authorize future forced scrolling.

## Sidebar and split-question details

Original unread request: remove the blue unread dot but keep its reserved empty
slot; make "New result" `theme::attention()` blue. This is separate from the
already-delivered blue Question label/no-Question-dot change. Preserve approval,
failure, running, offline/stale and hidden-descendant aggregation precedence.

For G1, retain the existing 500/700/500-width, 700-high surface characterization
and native long/short checks as non-failing evidence. Add real two-pane cached
question state, natural frame scheduling, focus shifts, next-question changes
and dictation-bar removal. Do not use forced refreshes to manufacture a pass.
No causal fix is accepted without a failing reproduction; if still absent,
report the gap unresolved rather than claiming it was repaired.

## Native inventory and acceptance

Cover mixed thinking/tools/plans, dense and sparse groups, pending/completed
edits, semantic diffs, terminal live/ended output, failed tests/cases, program
source/value, structured/raw result toggles, child prose/tools, approvals,
questions, paused streams, nested disclosure and mode/attachment composers.

Capture primary scenes wide/light, then critical hierarchy/thinking/child/
question/diff states narrow and dark. Include three/four-call and lifecycle
transitions, not just one static happy path. Keep fonts and painted ellipsis in
native checks; headless geometry alone already missed one truncation failure.
The [verification matrix](verification.md) defines provenance and pass limits.
