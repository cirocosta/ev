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
qualified choices. Choices restores the initial model list and settings.

Composers and Buttons switch sections; Light/Dark changes the whole
window's actual palette. Reset restores every composer specimen. Inputs,
question choices and pending-input removal work locally. Submit, stop,
editor and plan actions send no requests. The page scrolls and stacks its
columns in a narrow window. Its navigation moves below the title at narrow
widths. It uses no personal state or server.

`showcase --gallery buttons` opens the existing button gallery directly.
Its First and Second fields retain their drafts across redraws and section
changes. Click or Tab between them to inspect normal focus and typing;
Reset clears both. Forced button states remain labeled appearance samples.
`--gallery` and `--auto` cannot be combined; the numbered button and feed
poses remain available through ordinary `showcase --auto`.
