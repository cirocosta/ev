# Context for contributors

See [Context](context.md) for what the model receives.

## Try prompt changes without a rebuild

For contributors: start the server with `EV_PROMPT_LAB` set to a directory.

```sh
mkdir -p /tmp/lab
cp crates/ev-session/prompts/system.md /tmp/lab/system.md
EV_PROMPT_LAB=/tmp/lab ev serve
```

| File in the directory | Replaces |
| --- | --- |
| `system.md` | The first section of the system prompt |
| `codemode.md` | The code mode section |
| `codemode-tool.md` | The description of the code mode tool |
| `memory.md` | The memory section |
| `consolidate.txt` | The instructions of a memory consolidation run |

A missing or unreadable file leaves the built-in text; other sections
cannot be replaced. ev reads the files for each model call, so an edit
needs no restart. Use a separate server with its own `EV_STATE`, as
[CONTRIBUTING.md](../CONTRIBUTING.md) shows.

## For contributors

- [prompts.rs](../crates/ev-session/src/prompts.rs): `compose` and
  `compose_claude`. Its tests compose every kind of session with each
  tool removed and fail when the text still names that tool in
  backticks; add a guard or a condition when one fails. They also hold
  `CONTRADICTIONS`, pairs of phrases that give opposite orders. ev's own
  text must hold no pair. Your instruction files can: ev does not report
  a pair when it creates a session.
- [context.rs](../crates/ev-session/src/context.rs): `prepare_context`,
  which adds skill bodies and Plan mode guidance before a request.
- [runtime.rs](../crates/ev-session/src/runtime.rs): `run_loop` (the
  threshold and the trigger), `compact_inner`, `keep_boundary`,
  `estimate`, and `capture_prompt`. [summary.rs](../crates/ev-session/src/runtime/summary.rs)
  builds the bounded fallback summary request.
- [hosted.rs](../crates/ev-session/src/runtime/hosted.rs): the loop for
  the `claude` adapter.
- [authority.rs](../crates/ev-protocol/src/authority.rs):
  `conversation_records`, which applies a compaction to the recorded
  messages.
- [tools.rs](../crates/ev-session/src/peers/tools.rs): the
  `session_context` tool.
- [prompts.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/prompts.rs) and
  [compaction.rs](https://github.com/cirocosta/ev/blob/144c5067db7de602f8f910b010565f7d159c3669/crates/ev-view/src/session/compaction.rs) in the
  previous viewer: the Prompt view and the paused-compaction block.
