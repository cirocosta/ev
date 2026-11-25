# Session feed on reconnect

When iOS marks a replay live, every durable record in the fold should belong
to the journal that answered the request, through its replay watermark.
A numeric cursor suffices while the same session at the same endpoint keeps
an immutable prefix. If recovery can replace a previously visible record,
length alone cannot establish that the old prefix still belongs there.

## What the phone can observe

| Action | Source and assumption |
| --- | --- |
| Retain a view or reopen from disk | [EventLog.kept](../../apps/ios/EvKit/Sources/EvKit/EventLog.swift) reads a contiguous disk prefix. The view can be ahead of or behind it. Another follower can replace disk while the old view survives. The phone folds only the disk suffix after its memory cursor. This can join two different histories. |
| Attach | [EvClient.follow](../../apps/ios/EvKit/Sources/EvKit/Follow.swift) requests after the disk cursor and remembers the greater of the disk and view cursors. The server rejects a cursor past the end. [The server stream](../../crates/ev-server/src/stream.rs) sends its captured replay followed by its Live marker. An append after that cut belongs to subsequent delivery. |
| Receive and reconnect | [Transcript.apply](../../apps/ios/EvKit/Sources/EvKit/Transcript.swift) skips duplicates by sequence. The model interrupts a stream after any number of records and resumes from the last received record. A server snapshot supplies one ordered, gap-free stream per attachment. |
| Reset or publish | If replay ends behind the held cursor, the client resets. [SessionModel.receive](../../apps/ios/EvMobile/SessionDetail/SessionModel.swift) clears the fold on reset and publishes replayed rows on Live. The model observes the durable fold at this boundary. |

## Checked decision

`SessionFeed.cfg` checks a **proposed** content-bound resume checkpoint. If
the server can cover the retained view, it verifies that prefix against the
same journal cut it will replay. A mismatch requires a reset. The equality
in `CheckpointMatches` abstracts a faithful prefix identifier. Implementing
this requires both sides to agree on which durable representation is covered.
For example, use an opaque server checkpoint for a canonical durable
projection, including its schema version. Both full and compact streams must
attest the same projected content, or bind the token to the specific view.
The checkpoint carried in memory or extended from disk must belong to the
records actually folded. A fresh disk token alone cannot certify a retained
view. A simpler alternative is replaying from zero and replacing the fold
when the journal's identity is uncertain.

The shipped protocol takes that simpler route. A server with
`journal-lineage-v1` names the journal's life in an `X-Ev-Lineage` header
before its replay, and a restore or repair that rewrites the journal gives
it a new lineage ([stream](../../crates/ev-server/src/stream.rs)). The phone
keeps the lineage beside its disk log, carries the view's lineage into
[EvClient.follow](../../apps/ios/EvKit/Sources/EvKit/Follow.swift), and starts
the view and the log over when the answer names another life, or names none
after a named one. The lineage plays the role of `CheckpointMatches` at the
granularity of a whole journal life.

`SessionFeed.length.cfg` models the length-only decision that remains for a
server that names no lineage. The phone holds old record 1. Restore the
journal to zero and append a different record 1. The phone asks after 1 and
receives Live. The old payload stays visible. The
[Swift regressions](../../apps/ios/EvKit/Tests/EvKitTests/FollowTests.swift)
`aReplacedJournalIsNeverMixedWithTheOldOne`,
`aViewThatComesBackOverAnotherLifesLogStartsOver` and
`anAnswerOfNoNamedLifeDoesNotContinueANamedOne` replay that trace with a
named lineage and require a start over. The server's
`journal_lineage_changes_after_a_same_length_offline_restore` in
[stream tests](../../crates/ev-server/src/stream/tests.rs) checks that a
same-length restore changes the lineage.

`SessionFeed.held.cfg` drops the check for a replay ending behind the view.
With no disk records and one record in memory, restore the server to zero.
The phone asks after zero. A Live with no records must cause a reset.
`aReplayThatEndsBehindTheViewStartsTheViewOver` exercises the shipped guard.

Three additional mutants distinguish candidate fixes.

- `tail` compares the record at the cursor. Old [A, X] and new [B, X]
  have the same last record but show different earlier messages.
- `disk` borrows a same-length disk checkpoint. Keep A in memory while
  another follower writes [B, C] to disk. Applying only its suffix gives
  [A, C]. The server confirming [B, C] proves nothing about that view.
- `http` verifies at the HTTP boundary and skips the server's internal
  reattachment after a subscription ends. The server itself calls `attach`
  again by session id and sequence inside [follow](../../crates/ev-server/src/stream.rs).
  It must verify continuity there or close the socket and force a checked
  HTTP reconnect. A server integration test can hold a subscriber across
  unload, restore a replaced journal, wake it, then inspect the next replay.

The finite model has two sequence positions, one possible restore between
attachments, independent old or new payloads at each rewritten position, a
cache refresh before reopening, and any number of reattaches. It checks safety at the replay marker. The server might never
reply. Neither eventual delivery nor real-world restore frequency is assumed.
It models one consuming view. Disk write atomicity, cancellation between
main-actor slices, transient token deltas and the UI's post-Live rendering
are outside this check. [KeptFoldTests](../../apps/ios/EvMobileTests/KeptFoldTests.swift)
exercise follower takeover and cancellation between slices.

[Issue #1562](https://github.com/cirocosta/ev/issues/1562) tracked the resume protocol.
