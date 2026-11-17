# Component gallery

`cargo run -p ev-desk -- showcase --gallery composers` opens the real
composer widgets together in a native window, with synthetic local state.
The three columns show drafting and slash choices; Plan, working and
paused goals and queued inputs; questions, send failure, control handover
and stopping. The Plan and goal specimens share their draft and width.
Use Message mode to see a question's saved draft, Confirm state for the
control prompt, and Show closed for the closed-session variation.

Composers and Buttons switch sections; Light/Dark changes the whole
window's actual palette. Reset restores every composer specimen. Inputs,
question choices and pending-input removal work locally. Submit, stop,
editor and plan actions send no requests. The page scrolls and stacks its
columns in a narrow window. It uses no personal state or server.

`showcase --gallery buttons` opens the existing button gallery directly.
`--gallery` and `--auto` cannot be combined; the numbered button and feed
poses remain available through ordinary `showcase --auto`.
