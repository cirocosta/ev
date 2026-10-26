# Authoritative fold reference

`authority-go.json` was generated on 2026-10-23 by the Go
`sdk/go/event.State` implementation at migration base
`0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0`.

Each case contains an independent event sequence. Each step records whether Go
accepted the event and the resulting durable sequence, provider-neutral messages,
queue, turn, pause, title, memory, and pending voice context. Rejected events keep
their proposed sequence number so the next step can exercise the same boundary.

The cases cover every persisted event type known by that fold, including
workspace provisioning, native compaction, companion exchanges and observations,
archive review/deletion, delegation, bug reports, and diagram repair.
They include rejected transitions as well as successful transitions. The Rust
reference test also compares complete state before and after every rejection.
The original `aside` case was removed when tool-free asides were retired.

These fixtures remain usable without Go. They are evidence of the source
implementation, not fixtures generated from the replacement Rust fold. The
Go generator is retained locally at `.agi.local/authority-fixtures/generate.go`
for this migration workspace; the base commit identifies the source oracle.
