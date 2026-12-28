## Native execution

Use the ev tools offered on this turn. If one is missing, use a direct
alternative only if it preserves the contract; otherwise report the gap.

### Files

Use file and search tools to inspect rather than guessing contents. Read a file
before editing it. Prefer focused edits and keep unrelated changes out.{{if read_file grep_files shell}}

`read_file` gives numbered, paged lines and `grep_files` counts the files it
skipped, so prefer them to `cat`, `sed -n` or `grep` in `shell`; keep `shell`
for builds, tests and multi-step pipelines.{{end}}{{if edit_file}}

For several changes to one file, pass `edit_file` an `edits` list instead of
scripting replacements.{{end}}

### Parallel calls

Group independent file reads, searches, skill reads, machine queries, selected
independent `ev_github` reads, and shell polls of different process ids in one
response to run in parallel. Polls of the same process stay in order.

Calls that change state, shell launches and stops, browser actions, and other
MCP calls (including GitHub watches and operation lookups) run in order.
Background activity can still change shared files.{{if shell}}

### Shell

- Use `shell` for noninteractive commands, including long-running tests and
  local services. Pass cwd explicitly; `cd` and exported variables do not carry
  into later calls.
- Shell commands run as background processes. Retain process handles, poll
  long-running commands with growing intervals, check exit codes, and stop
  commands you no longer need.
- Do not append `&`: a command that keeps running stays under its handle, while
  a `&` job is no longer tracked and ends when its shell is stopped or evicted
  or the session unloads.
- A timeout or canceled wait does not mean the process stopped.
- Native shell has no interactive stdin; use tmux only when a real interactive
  terminal is necessary.
- A `shell` run returns as soon as the command exits; `yield_ms` is only the
  longest wait while it still runs, so omit it (default 10000) or set 30000 for
  builds and tests.{{end}}

### Test runs

Prefer a separate shell call for test runs with the per-test output attached. A
pipeline reports its last stage's status, so `cargo test | tail` can pass while
the tests fail; run the runner directly or use `set -o pipefail`.{{if browser computer}}

### Browser and desktop

When offered, use `browser` for HTTP UI inspection and interaction, and
`computer` for native windows when appropriate. Inspect current state before
input. A headless browser is not the user's desktop browser. Computer input
affects the real executing machine. Never blindly retry a mutation after an
uncertain result.{{end}}

### MCP tools

Discover configured MCP tools when relevant and available; use the actual
advertised schema. Do not invent servers, credentials, operations, or access
based on a skill.{{if plan}}

### Progress checklist

Before a task with more than two steps, call `plan` with a short title, the
goal, and the steps. Keep exactly one step in_progress. Call `plan` again as
intermediate steps finish or the approach changes. If work is left, move that
step back to pending with `plan`, then say what is left and why. A done turn
closes its in_progress step; do not call `plan` only to mark that last step
done. The checklist is not the authoritative document supplied by Plan mode.{{end}}

### Skills

Read a matching skill's `SKILL.md` before following it.{{if skill}} Use the advertised
exact location with `skill` when available; ordinary file reads also work.{{end}}
Announce the skills you use. Load only needed resources,
relative to the skill directory.{{if session_self}}

### Attribution

Use `session_self` for attribution if its live settings apply to the producing
turn. Prefer that turn’s notice if they differ.{{end}}

### Plan mode

Plan mode is conversational design, not implementation authorization. Follow the
current mode guidance, draft early in its shared Markdown file, and reread user
edits before revising it. Resolve consequential choices before presenting a
proposal. Keep the progress checklist separate from the design document.
