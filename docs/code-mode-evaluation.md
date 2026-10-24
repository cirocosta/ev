# Real-session code-mode evaluation

This is a method, not a performance result. `scripts/codemode-eval` uses
only the public Go SDK against an explicitly selected **disposable ev server**.
It never starts or discovers a server. Do not point it at a personal server.
Real Codex turns cost money; compilation and `-help` do not run turns.
Initial measured results, including a corrected-prompt rerun and the original
failures, are in [code-mode measurements](code-mode-results.md).

## Run

Build and start an isolated server following CONTRIBUTING.md's scratch-install
instructions. Disable companion/routine/background model work in its settings
so unrelated calls do not contaminate measurements or incur unbudgeted spend.
Keep the same native tool catalog advertised for both arms, including codemode.
The server must contain the native Lisp tool and its `json` builtin. Configure
provider access separately; no credentials belong in the report or command line.

From the checkout root, once that server is ready:

```sh
go run ./scripts/codemode-eval \
  -socket /absolute/scratch/state/ev.sock -scratch-server \
  -report /absolute/scratch/codemode-report.json \
  -model YOUR_CODEX_MODEL -effort YOUR_EFFORT \
  -trials 2 -timeout 3m -max-calls 24 -allow-paid
```

Alternatively pass `-url` instead of `-socket`; a bearer token can be supplied
through `EV_EVAL_TOKEN` (never printed). The harness and server must share the
same filesystem and absolute paths. The scratch-server flag is an operator
attestation, not proof of server isolation. No default endpoint is accepted.
The report must not already exist and is created mode 0600; use a private
scratch directory. Raw session events can contain provider replay state, so
treat reports as sensitive even though the harness never records auth tokens.

## Workload and controls

Each session gets a fresh temporary workdir with deterministic `records.json`.
The fixture project has its own AGENTS.md. Sessions run provider `codex` with
explicit model and effort and full tool permissions. This is not a sandbox.
The fixture is removed afterward and sessions are closed/archived; server-side
session journals remain in the disposable server state for inspection.

Three tasks select rows `[id,region,active,amount]` where region=2, active=1,
and amount>100. Small (24 rows) returns ordered IDs. Medium (240) and large
(1,200) return count and sum. Data fits the shell output limit. Amounts have
four fixed categories, allowing exact sums using weighted filtered counts:
no unsupported reduce, mutation, or recursive Lisp definitions are needed.
These sizes are relative fixture sizes, not claims about production workloads.

Native prompts prohibit codemode but allow efficient shell/Python processing.
Lisp prompts require acquisition via nested `call` and processing with Lisp.
Shell `cat records.json` returns a process-observation JSON object: parse that
object and then parse its `output` string. `read_file` text adds line numbers; its structured `data.content` is raw content,
but this controlled workload deliberately admits only shell acquisition in the
Lisp arm. This is not a comparison of every possible structured tool pipeline. Lisp prompts include syntax/acquisition guidance, so
this measures a guided, best-effort pipeline rather than unaided discovery.
The same task/data and fresh context are used in each matched pair. Order
alternates AB/BA with task and trial parity; default two trials give 12 sessions,
and the absolute maximum five trials gives 30. Repetitions use identical data.
Fresh sessions are not guaranteed cold: provider prompt caches and server/OS
caches are shared, are not reset, and may carry over across arms. Alternating
order reduces but does not eliminate order/cache effects. There is no warmup, automatic retry of bad results, or post-hoc task selection.

## Measurements and interpretation

The report checkpoints after every session, retaining persisted events delivered
through completion or the stopping point (not events emitted during cleanup).
Wall time is monotonic client elapsed time immediately before Submit through
receipt of turn.end, including HTTP submission and event-delivery overhead.
It excludes session creation. Usage is summed from `message.call.usage`;
input includes cached input, output includes reasoning (do not add subsets).
Model requests count completed model calls plus their reported retries.
Outer and nested tool calls are counted separately using `parent_call`.
Failed tools count failed result events. Repair attempts are operationally
defined as the next emitted tool call after one or more failed tool results;
this is not an assertion that the model semantically repaired the error.

Final answers must parse as exactly one JSON object (an enclosing code fence
is accepted), with exact keys/values and array ordering. Duplicate keys are rejected, and
integer values are compared without float64 rounding. No hand scoring.
Native compliance requires tools and zero codemode calls. Lisp compliance
requires codemode and nested calls, no direct outer native calls, and only
nested shell `action=run, command=cat records.json`. Other commands, including
Python computation hidden inside shell, mark the run noncompliant. Structural
audit cannot prove all computation occurred in Lisp rather than model reasoning;
retain and inspect source arguments before claiming a clean mechanistic result.
`clean` requires correctness, structural compliance, and turn status `done`.

Compare only pairs with **both** arms clean; report excluded runs and all-arm
correctness/compliance rates alongside paired wall latency, token counts,
requests, calls, failures, and repair attempts. Show per-task results and paired
ratios, medians, and spread, not only a pooled mean. Do not call fewer tool calls
or one noisy run a speedup. Inspect cache-hit differences and alternate ordering;
small samples do not establish significance. The harness intentionally emits raw
measurements rather than automatically declaring an overall winner.

## Limits and cleanup

Every session has a timeout; SIGINT cancels evaluation. The known active turn
is interrupted on early termination and Close is attempted with an independent
15-second cleanup context per operation (interrupt and Close have separate
contexts). Cleanup errors are retained separately; an unsuccessful turn status
or a session/cleanup error stops further trials. Check the report
for cleanup errors and stop the disposable server after the experiment.

`-max-calls` is a conservative **observed** combined budget: completed model
requests (including retries) plus outer/nested calls. It stops at the threshold.
The HTTP API exposes completed requests and persisted calls, not a server-side
pre-dispatch spend limit. A batched tool message or requests already in flight
can overshoot; failed model attempts may not emit usage at all. Therefore this
is not a hard financial/provider-call cap. For a strict cap, the server/provider
must enforce it before dispatch; do not authorize paid runs if that is required
and unavailable. The hard session cap is 30, with no harness-created child
sessions; prompts prohibit delegation but native behavior should still be
inspected. Tools execute with the server account's privileges.


## Deterministic preflight (no paid calls)

```sh
go test -v ./scripts/codemode-eval
golangci-lint run ./scripts/codemode-eval
go run ./scripts/codemode-eval -help
```

Unit tests cover exact grading, deterministic matched fixtures/order, structural
call restrictions, usage/retry/failure/repair counters, observed budget stopping,
and SDK create/claim/submit/follow/interrupt/close behavior against a local fake
HTTP server. They do not establish live provider quality or performance. In
particular, this serial filtering/aggregation suite cannot establish the best
overall tool strategy for diverse engineering work, concurrent fan-out, MCP,
read_file structured acquisition, or long-running process polling. Broader
matched workloads and human source audits are needed before an overall claim.
