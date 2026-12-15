# Native diagram examples

These examples exercise ev-mermaid's native `eventmodeling`, `gantt`, and
`swimlane-beta` renderers. The PNG snapshots show native `Scene` output exported
by the [gallery test](../mermaid/gallery.rs) and rasterized to PNG. The gallery uses a
dark palette and fixed-width text measurement (`FixedWidth(0.56)`). These are not
ev-gui screenshots or claims of pixel equivalence to Pele.

## Event modeling

[Data cards source](eventmodeling-data.mmd): commands and events reference reusable
data blocks.

![Event modeling with reusable data cards](eventmodeling-data.png)

[Streams source](eventmodeling-streams.mmd): a reset frame introduces an external
event stream, followed by processor, command, and event frames.

![Event modeling across external and cart streams](eventmodeling-streams.png)

Supported syntax includes `tf`/`timeframe`, `rf`/`resetframe`, `entity`, namespaced
entities, and the kinds `ui`, `cmd`/`command`, `evt`/`event`, `rmo`/`readmodel`, and
`pcr`/`processor`. Frames use one-to-three-digit IDs and advance in source order,
not numeric ID order. Implicit relations use the nearest earlier frame in another
lane; reset frames suppress implicit incoming relations. Explicit `->>` sources
refer to earlier frames or the frame itself.

Inline data, `[[reference]]` data, `data` blocks, `note` cards, `gwt` given/when/then
cards, `title`, `accTitle`, and `accDescr` are parsed. Data type tags are `json`,
`jsobj`, `figma`, `salt`, `uri`, `md`, `html`, and `text`; payloads render as text,
not embedded HTML, images, or interactive content. Layout is horizontal only.
See the [parser](../../src/eventmodeling/parser.rs) and
[semantic tests](../eventmodeling.rs).

## Gantt

[Project source](gantt-project.mmd): dated tasks, sections, durations, and an
`after` dependency.

![Gantt project schedule with two sections](gantt-project.png)

[Numeric source](gantt-numeric.mmd): `dateFormat X` with numeric values and an
`axisFormat %s` axis.

![Gantt chart with a numeric seconds axis](gantt-numeric.png)

Supported syntax includes task IDs, explicit starts and ends, implicit starts
from the preceding task's end, `after`/`until` dependencies, sections, and the tags
`active`, `done`, `crit`, `milestone`, and `vert`. Duration units are `ms`, `s`, `m`,
`h`, `d`, `w`, `M` (months), and `y`. Calendar controls include `excludes`,
`includes`, `weekend friday`/`saturday`, and `inclusiveEndDates`. List individual
weekday names instead of `excludes weekdays`.

Scheduling uses deterministic UTC calendar arithmetic, with no clock read and no
default "now" marker. The first task must have an explicit start or a resolvable
`after` dependency; an implicit missing first start fails. Subsequent implicit
starts use the preceding task even across sections. Dates must remain in years
1 through 9999. Missing IDs, dependency cycles, excessive calendar work, and
excessive tick counts fail during parsing.

`dateFormat` supports numeric tokens `YYYY`, `YY`, `M`, `MM`, `D`, `DD`, `H`, `HH`,
`m`, `mm`, `s`, `ss`, `SSS`, bracket literals, and Unix timestamps (`X` seconds,
`x` milliseconds). Calendar formats need a year; time-only formats such as
`HH:mm` anchor to 1970-01-01 UTC. Named-month input and timezone tokens are not
supported. `axisFormat` supports `%Y`, `%y`, `%m`, `%d`, `%e`, `%H`, `%M`, `%S`,
`%s`, `%Q`, `%a`, `%A`, `%b`, `%B`, and `%%`, including named month labels.
`tickInterval`, `weekday`, and `topAxis` control the axis. An explicit
`todayMarker` date in the configured `dateFormat` draws a marker; clock-dependent
or CSS-style marker values do not. Click directives have no interactive effect.
See the [parser](../../src/gantt/parser.rs),
[calendar implementation](../../src/gantt/calendar.rs), and [tests](../gantt.rs).

## Swimlanes

[Support source](swimlane-support.mmd): a service request moves between customer,
support, and engineering lanes.

![Support workflow with three swimlanes](swimlane-support.png)

[Approval source](swimlane-approval.mmd): a decision branches to account creation
or returns the application for changes.

![Approval workflow with a decision and return edge](swimlane-approval.png)

`swimlane-beta` reuses flowchart node, shape, edge, and label syntax. Directions
are `LR`, `RL`, `TB`, `TD`, and `BT`. Top-level `subgraph` declarations form ordered
lanes with shared ranks. Nested and empty groups are supported; loose nodes join
one unnamed lane after the declared lanes. Subgraph-local `direction` statements
are ignored. Decisions, labeled edges, cycles, and parallel edges are supported.

Lane titles stay unrotated because `Scene` has no text rotation. Routing uses
bounded orthogonal edge tracks rather than Pele's iterative dummy-node
optimization, so paths and spacing can differ. CSS styling and click directives
have no effect. See the [swimlane implementation](../../src/swimlane/mod.rs),
[shared flowchart parser](../../src/flowchart/parse.rs), and [tests](../swimlane.rs).

## Provenance

The six `.mmd` files are verbatim entries from Pele's documentation corpus at
commit [`1dd58b7ebb0ec654fa7dc4304d50cf8fd3a65d7b`](https://github.com/obsidianmd/pele/tree/1dd58b7ebb0ec654fa7dc4304d50cf8fd3a65d7b).
Indices below are zero-based JSON array indices, not example numbers:

| Local source                | Pele corpus                                                                                                                                      | Index |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ | ----- |
| `eventmodeling-data.mmd`    | [eventmodeling-docs.json](https://github.com/obsidianmd/pele/blob/1dd58b7ebb0ec654fa7dc4304d50cf8fd3a65d7b/tests/corpus/eventmodeling-docs.json) | 3     |
| `eventmodeling-streams.mmd` | same corpus                                                                                                                                      | 5     |
| `gantt-project.mmd`         | [gantt-docs.json](https://github.com/obsidianmd/pele/blob/1dd58b7ebb0ec654fa7dc4304d50cf8fd3a65d7b/tests/corpus/gantt-docs.json)                 | 0     |
| `gantt-numeric.mmd`         | same corpus                                                                                                                                      | 9     |
| `swimlane-support.mmd`      | [swimlane-docs.json](https://github.com/obsidianmd/pele/blob/1dd58b7ebb0ec654fa7dc4304d50cf8fd3a65d7b/tests/corpus/swimlane-docs.json)           | 2     |
| `swimlane-approval.mmd`     | same corpus                                                                                                                                      | 9     |

Pele is MIT-licensed; see [NOTICE](../../NOTICE) for attribution and license text.

## Regenerate snapshots

From `view/`, generate SVGs from the native renderer:

```sh
EV_MERMAID_GALLERY="$PWD/crates/ev-mermaid/tests/examples" cargo test -p ev-mermaid --test mermaid gallery:: -- --ignored --nocapture
```

The gallery reads each sibling `.mmd` file and writes a same-stem `.svg` beside
it. To rasterize those SVGs, install `rsvg-convert` (librsvg) and use the viewer's
bundled IBM Plex fonts through an isolated fontconfig configuration:

```sh
scratch="$(mktemp -d)"
printf '<fontconfig><dir>%s</dir><cachedir>%s</cachedir></fontconfig>\n' \
  "$PWD/crates/ev-view-ui/assets/fonts" "$scratch/cache" > "$scratch/fonts.conf"
for svg in crates/ev-mermaid/tests/examples/*.svg; do
  FONTCONFIG_FILE="$scratch/fonts.conf" rsvg-convert "$svg" -o "${svg%.svg}.png"
done
rm -r "$scratch"
```

The committed PNGs use librsvg 2.63.3 at the SVG's native dimensions. Font and
rasterizer versions can change antialiasing; semantic and containment assertions
live in the tests, not pixel comparisons.
