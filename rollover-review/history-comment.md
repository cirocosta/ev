`[dot]`

**P2 — A bounded empty-chapter scan can make the rest of a conversation unreachable.** The scroll trigger currently treats `history_len > 0` (rows already loaded) as “an earlier chapter is available.” Those are different states. `History::project_history` intentionally stops auto-walking after nine empty predecessors (good for bounded work), but when none contributed a visible row this predicate suppresses every manual retry. The new docs promise that scrolling up reaches earlier messages.

I reproduced this on exact head `97abb838e4abb7e575514fabe5533dbe21276802` using the actual scripted Desk `Assistants` rig, not a reimplementation: chapter 1 contains `hello` / `the answer`, chapters 2–10 are closed and empty, 11 is live. Record the fake Source's followed IDs; wait for the initial scan to reach chapter 2, confirm chapter 1 has not been loaded, then dispatch six upward wheel events through the real UI. The real Release test fails in 0.71 s:

```text
assistants::scrollback_reaches_the_earlier_exchange_after_nine_empty_predecessors ... FAILED
scrolling up should request the remaining predecessor
```

Control: the existing one-empty-predecessor test passes, and all **39 transcript tests** pass on this rebased head (including the find Escape regression). Only a test fixture was changed for the red run.

Suggested next step: publish an explicit `history_more` / ready-to-request bit in `SessionSnap`, derived from the remaining predecessor and no pending fetch. Use that instead of the number of rows when the reader scrolls near the top. Keep the nine-empty automatic scan cap; do not scan unbounded history or ask on every paint. The regression should require the bounded initial scan, then an explicit wheel action that loads the earlier exchange. A history-free assistant shouldn't send more-page messages on scroll. I'm testing that small candidate against the same rig now.
