# Latest tool item

**Status: implemented.** This is the historical implementation plan for
the terminal's latest-tool display, not a pending feature. The current
implementation is in `internal/term/view.go` and `internal/term/editor.go`,
with regression coverage in `internal/term/latest_test.go`.

Keep the event log and fold unchanged. View will retain only a pending tool item's compact summary as presentation state. For interactive output (an Editor sink), calls and results replace an expanded item; replacement by another visible item commits the prior compact summary. A matching result updates its call, not a new scrollback item. Assistant prose and other visible events flush the item before writing normally; successful turn end leaves it alone. Noninteractive output retains its current compact behavior.

Editor owns expanded text and bounds it at draw time using terminal cell width and height, after reserving composer/status space. Pretty print JSON results and extract shell output, showing the tail with an explicit omitted indicator. Clip wide rows explicitly, never permit expanded rows to wrap. Unknown terminal height uses a conservative budget. Tests cover replacement, prose, turn end, replay, and row bounds on small screens. No new dependencies.

Review adjustments: budget the entire region, including small screens, not only the expanded item; use real narrow widths and expand tabs. Finalize a view on detach/session switch, but not suspend. When a batch lists A and B before results arrive, each call is a visible item; a result for an already committed call is a new visible item (immutable scrollback is never rewritten). Prose in a message precedes its tool calls. Pretty printing must retain JSON number spelling.

Independent implementation review found shell poll arguments being mistaken for observations; fixed by formatting arguments as JSON independently of result decoding, with a regression test. Its concern about repeated call names in batches is an intentional consequence of the visible-item policy above: a displaced call and a later result are separate visible items, each committed once, rather than rewriting history. JSON indentation uses json.Indent so large numeric IDs are not rounded.
