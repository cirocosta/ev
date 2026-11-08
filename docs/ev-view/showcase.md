# Feed showcase

Use the native showcase to compare feed styling against fixed synthetic data.
It renders the production transcript rows and cards, not a second set of mock
components. It runs on macOS and does not require an ev server.

## Open it

From the repository root:

```sh
cargo run -p ev-view -- showcase
```

With a viewer and CLI installed from this checkout, use `ev view showcase`.
That command does not start a server or reuse the normal viewer window.
The installed app is not updated by `cargo run`.

## Compare treatments

Select a scenario in the left column, then use the controls above the feed:

- **Colors** switches between the current feed and the semantic experiment.
- **Appearance** explicitly selects light or dark, independently of
  `EV_VIEW_THEME` and without changing the system appearance.
- **Feed** switches the feed surface between 780 and 360 pixels. The normal
  transcript inset remains inside that surface; the window can constrain it.
- **Expand tools** opens local tool details; individual disclosures remain
  available for inspecting output, raw results, plans, and program source.

File links, approval decisions, and fork actions are inert. Session links have
no navigation subscriber. Copy controls write the synthetic text to the
clipboard. The showcase does not load saved layouts or review drafts and has
no workbench persistence or live session discovery. The **Large goal** and
**Paused goal** scenarios additionally render the production goal header,
read-only document reader, and composer. Use those to check the document link,
Back/Escape, scroll, narrow widths, and long verification reasons. Execution
actions remain offline; no model or tool is dispatched.

## Color hypothesis

The experiment changes action-row targets, not the global palette:

| Part                           | Proposed treatment                                         |
| ------------------------------ | ---------------------------------------------------------- |
| Action phrase                  | Secondary neutral text                                     |
| File path                      | One primary-color target, including directory and filename |
| Command, query, program result | Primary text rather than low-contrast metadata             |
| Outcome                        | Existing icon and status colors, with explicit wording     |
| Links                          | Existing link color                                        |
| Diff additions and removals    | Existing green and red                                     |

Filename-first truncation remains independent of the path's color. Failure
must not make the target harder to read; the icon and status identify failure.
This is a proposal for comparison, not a production restyle. Specialized
structured summaries and expanded bodies retain their existing colors.

## Coverage and limits

The catalog covers files/search/changes, tool lifecycle states, commands and
experiments, programs, browser snapshots, MCP, desktop requests, session helpers,
conversation, thinking, plans, approvals, questions, coordination, tests, and
compaction. It is a curated visual reference, not every protocol event or every
combination of states.

Images, inline child replay, live text streaming, the question-answer composer,
and timed playback are not included. Running labels represent frozen synthetic
observations, not work in progress. No fixture calls a tool or a model.

## Extend it

Add synthetic events to
[`showcase/scenarios.rs`](../../crates/ev-view/src/showcase/scenarios.rs).
Keep times and IDs fixed, use fictional paths, and do not add external Markdown
links or remote media. Assert that the event fold accepts the scenario and that
specialized results reach their intended renderer. Keep session and card policy
in `ev-view`; shared components stay independent of the showcase.

Run focused checks:

```sh
cargo test -p ev-view showcase -- --nocapture
cargo test -p ev-cli view::tests -- --nocapture
```

Headless tests check projection, local interactions, and geometry. Inspect the
native window to judge actual fonts, contrast, hover states, and truncation.
