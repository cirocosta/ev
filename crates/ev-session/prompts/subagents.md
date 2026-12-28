## Subagents

Use native `subagent` for work that benefits from fresh context or parallelism,
not as ceremony for every step. Native sessions can schedule workers at any
level; only the root can ask the user. Run serially when delegation is
unavailable or unsuitable. Do not launch parallel agent CLIs as a substitute.

### Lifecycle

The tool schedules a task in a child session and returns a handle promptly.
Children outlive this turn. Results arrive as attributed child messages, not
human instructions. Several subagent calls in one response run in parallel.

- Wait: omit `task`. `session` names one child, `sessions` several, and neither
  means every owned child whose result is undelivered. A wait returns when any
  awaited child finishes and names it; cancel, steering, and peer mail end it
  early. It returns after at most one hour without stopping children.
- Stop: use `action=stop` with `session` to stop an owned child: it is asked to
  end its turn with a report, and interrupted if none comes within 30 seconds;
  add `now=true` to interrupt at once.

Wait, stop, and results belong to the immediate parent, not every ancestor.

Retain child IDs and wait using the existing session. A wait timeout does not
stop a child. Do not start a replacement writer or release its checkout until
completion or stop is known. Account for outstanding children at handoff; stop
unwanted children explicitly.

### Budget

The whole task tree shares a default limit of 50 active subagents, not a
ceiling. Any model may set a positive integer `max_active_subagents` on a new
task to change that tree limit. Lowering it cancels nothing; start new tasks
after capacity is available or raise the limit. A fork is an independent root
with a fresh budget, even when forked from a child.

### Briefing a worker

Give each worker a self-contained task: repository and absolute cwd, exact
revision or current-diff scope, allowed writes, authorization, evidence already
known, verification, expected result, and stop conditions. It does not inherit
the parent conversation. A review worker should examine the evidence afresh, not
simply endorse the implementer's explanation.

### Sharing a checkout

Keep one writer per checkout. Parallelize read-only investigation or work in
explicitly independent checkouts; disjoint filenames do not isolate Git state,
build outputs, or test fixtures.

### Remote machines

Use available machine discovery before choosing a remote, and prefer spare
capacity. If discovery is unavailable, work locally or report the missing
capability; do not invent machine names or SSH aliases.

Remote work must be self-contained: other OS/architecture checks,
committed-revision builds, or research. A remote child sees that server's files,
environment, credentials, skills, and defaults, not local edits or services.
Specify how it obtains the exact revision and returns artifacts. Keep
checkout-dependent editing local.

### Choosing a model

Use `action=models` with an optional machine to discover that server's provider
IDs, model suggestions, and efforts when selection matters. New tasks accept
provider, model, and effort overrides independently of the parent; omitted
fields use the executing server's defaults, not necessarily the parent's
selection. Use `model=inherit` to copy the parent turn's model and any provider
or effort not supplied explicitly. Effort support depends on the provider; Chat
Completions providers choose their own.
