# Component gallery

Use the [design-system contract](design-system.md) when comparing specimens.

`cargo run -p ev-desk -- showcase --gallery composers` opens the real
composer widgets together in a native window, with synthetic local state.
The three columns show drafting and slash choices; Plan, working and
paused goals and queued inputs; questions, send failure, control handover
and stopping. The Plan and goal specimens share their draft and width.
Use Message mode to see a question's saved draft, Confirm state for the
control prompt, and Show closed for the closed-session variation.

Draft's Plain, Uploading and Failed controls preserve its message while
changing a real attachment chip. Enter reports blocked uploads; Remove
works locally. Retry changes the chip to a frozen Preparing state and
starts no upload. Reset restores the original plain draft.

Slash commands' Staged control shows a provider, model and effort pick
through the production confirmation. Its synthetic `example` and `codex`
providers share `gpt-6.1-sol`; type `/model gpt-6.1-sol` to compare their
qualified choices. Type `/effort ` after picking Codex to see
its model's extended effort list. The example provider uses the
connection fallback. Choices restores the initial model list and settings.

Composers and Controls switch sections; Light/Dark changes the whole
window's actual palette. Reset restores every composer specimen. Inputs,
question choices and pending-input removal work locally. Submit, stop,
editor and plan actions send no requests. The page scrolls and stacks its
columns in a narrow window. Its navigation moves below the title at narrow
widths. It uses no personal state or server.

`showcase --gallery controls` opens the shared control gallery directly.
`--gallery buttons` remains an alias, and the numbered auto poses keep their
existing button references.
Its First and Second fields retain their drafts across redraws and section
changes. Click or Tab between them to inspect normal focus and typing;
Reset clears all three fields and restores the local icon toggle and segmented
choice. The Required field validates locally: an empty value shows the actual
error edge and message; typing a value clears the error. There is no disabled
field specimen because the toolkit has no disabled text-field API.

The icon button and Read/Edit/Compare segments use the shared live widgets.
Their feedback stays local and survives section and palette changes. The
selected-and-focused secondary-text reference uses TEXT_2 on FILL_3 over
BG_SIDE and is explicitly a forced appearance, not a sidebar interaction.
Forced button states remain labeled appearance samples.
`--gallery` and `--auto` cannot be combined; the numbered button and feed
poses remain available through ordinary `showcase --auto`.

## Repository review

`ev desk showcase --gallery changes` opens the production
[Repository Changes](repository-changes.md) view with two synthetic checkouts, a graph,
commit messages and file patches. Open staged changes, unstaged changes,
or a commit from History, or try the loading, empty and unavailable states.
Light/Dark applies the same palette used in a live review.

## Explorer filename find

The auto specimens `393-explorer-find-light` and `394-explorer-find-dark`
show the production Files pane with 245 synthetic rows, three expanded
folders and 20 matching filenames. The first match starts below the viewport
and is revealed by the real find path. Each matching filename contains two
highlighted occurrences; navigation counts rows, not occurrences. The query
and listings are seeded locally; this is an appearance specimen, not OS input
or recursive discovery.

```sh
EV_DESK_SHOTS=393-explorer-find-light,394-explorer-find-dark \
  cargo run -p ev-desk -- showcase --auto --screenshot target/explorer-find
```

For captures without a foreground window on macOS, the explicit test uses
Desk's actual offscreen Metal presenter, CoreText and bundled fonts on a
scripted host. It writes PNGs and layout JSON at 1200 × 800 points (scale two):

```sh
EV_EXPLORER_FIND_CAPTURE="$PWD/.agi.local/explorer-find/captures" \
  cargo test -p ev-desk --all-features --lib \
  auto::explorer_find::tests::native_find_captures -- --exact --ignored --nocapture
```

## Details title editor

These native poses show the focused title editor in dark mode and its
save error in light mode, both at 640 × 800 points. They reuse the same
draft and the real Details editor. The failure is seeded locally and
persists across redraws. The poses send no save request.

```sh
EV_DESK_SHOTS=391-details-title-edit-dark,392-details-title-error-light \
  cargo run -p ev-desk -- showcase --auto --screenshot target/ev-details
```

Add `64-details-idle-light,65-details-idle-dark` to the filter for the
idle page and `68-details-goal-light,69-details-goal-dark` for the page
with a goal.
