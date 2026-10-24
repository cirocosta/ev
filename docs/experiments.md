# Experiments

The native `experiment` tool lets an agent state a hypothesis and expected
observation, then run a command that tests it. ev records the prediction before
execution and returns the command's actual output and exit status. The agent
uses that evidence to explain whether the hypothesis is supported,
contradicted, or still unresolved.

Ask for a narrow check. For example: "Test whether the parser accepts an empty
input. State the expected observation before running the check."

Example tool arguments:

```json
{
  "hypothesis": "The parser accepts empty input without an error.",
  "expected": "TestParseEmpty passes and reports no parser error.",
  "command": "go test ./internal/parser -run '^TestParseEmpty$' -count=1"
}
```

Replace the package and test name with a real check in the project. A useful
hypothesis could be disproved by the result. Describe the expected observation
precisely enough to compare it with output. A successful command does not by
itself establish the hypothesis; it may have run no tests or checked something
else. A nonzero exit may be the predicted result of testing invalid input.

## Results and running commands

The result has the same shape as a `shell` observation: `id`, `running`,
`exit_code`, and `output`. `truncated` marks dropped output when present. An
unfinished command has a null exit code and keeps running. Use the returned ID
with the existing shell tool:

```json
{"action": "poll", "id": "sh1", "yield_ms": 1000}
```

Use the actual ID from the result. An empty poll of a running command includes
`suggested_yield_ms`: advisory backoff for the next poll, not an automatic wait or
retry. Explicit `yield_ms` values keep their existing meaning. `shell` with
`action: "stop"` ends it. Wait for completion and inspect any missing output before
drawing a conclusion.
Report an inconclusive result when the available evidence cannot distinguish
the hypothesis from alternatives.

The original hypothesis, prediction, and command stay in the session journal
with the observed result. They remain available after a reload. The tool does
not maintain a separate experiment record or ask another model for a verdict.

## Execution and limits

Experiments use the session's directory and environment. Optional `cwd` selects
another directory using the same rules as `shell`. They run with the same
permissions and process lifetime as shell commands. In `ask` mode, execution
requires approval. The command can change files or access the network with the
server account's permissions.

Optional `yield_ms` controls how long the call waits for an observation: 10,000
milliseconds by default, from 0 to 30,000. It does not limit execution time.
Interrupting a turn leaves its process running; stopping the process or shutting
down its session owner ends it.

`hypothesis` and `expected` each allow 2,000 Unicode code points. `command`
allows 16,384 UTF-8 bytes, and the complete arguments must fit 64 KiB. All three
fields must contain text. Experiments run serially with other state-changing
native tools. They are also available to native subagents; Claude Code sessions
use Claude's own tools.
