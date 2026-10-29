# Codemode live eval

Compare instruction changes using deterministic tasks and a real ev server.
Python's standard library is sufficient. These are paid model calls, not part
of the default test suite. The default model is
`deepseek/deepseek-v4.1-flash-1017` through OpenRouter. The historical
30-session budget is exhausted. The live command below requires a new explicit
budget and an owned disposable microVM; it grants neither.

```sh
uv run python -m unittest discover -s evals/codemode -v
cargo build -p ev-cli
# set OPENROUTER_API_KEY locally; never put it in command arguments
uv run python evals/codemode/run.py --binary target/debug/ev \
  --out .agi.local/codemode-eval/candidate --seeds 0,1 --run --disposable-vm
```

The output directory must not exist. Each case starts a fresh private server,
uses an empty configuration and Codex home, and disables background routines.
Future live runs require `--disposable-vm` and use `--permissions full-access`.
Run only inside an owned disposable microVM, not on a personal host. The flag
records caller acknowledgment; it does not detect or provision a VM. Tools are
not sandboxed by this runner. Prompts request read-only fixture work and prohibit
subagents, but shell/Python read/compute work is available. The first 30 historical
runs used `ask` and declined effects; retain that label and do not pool those
results with future full-access comparisons. Synthetic task directories
and private state remain in short temporary paths named in each result.

Cases cover integer aggregation in one file, six files, log counting, and a
small direct-read control. Answers are compared with exact JSON types, values,
and ordering; integer cents avoid floating-point tolerances. Use identical seeds
and prompts across binary arms. The runner allows at most 30 sessions per
invocation and 180 seconds per session. Keep a separate experiment-wide count
when running several invocations. It never retries automatically.

Keep the same checkout and Cargo target directory between builds. Copy the old
executable into ignored scratch before rebuilding. Run each copied executable
with this runner, alternating baseline/candidate order on a second seed. The
manifest hashes the binary and current instruction source files; source hashes
are provenance only if those files match the supplied executable. Preserve
source snapshots beside old executables when comparing rebuilt variants; pass
`--source-root` to the matching snapshot root.

`experiments.json` defines instruction components, candidate profiles, hypotheses,
and crossover lineage. Select one with `--profile recipes`, `--profile repair`,
`--profile fanout`, or `--profile crossover`. Components are loaded as the private
EV_HOME's AGENTS.md, so variants require no rebuild. The manifest saves the exact
composed text. These overlays screen hypotheses; verify a selected text again
when integrating it into compiled tool/system instructions. Distinct processes
may run separate cases concurrently, but each must use a new output directory;
keep the total paid-session count across them within the experiment budget.
`read_fanout_widths` measures calls expressed together, not actual execution
overlap; use deterministic scheduler tests for the latter.

Each case records its prompt, stdout/stderr, journal, final answer, exact oracle,
timeout, tool counts, failed program diagnostics, first-program success, recovery,
missing results, and model token usage. Missing/partial journals are explicit and
cannot pass. Script attempts are a heuristic for Python/Node/Ruby/Perl commands,
not proof that a script ran. A failed nested call may have effects; this runner
does not retry programs. Client and server process groups are signaled after each case, including
timeouts and leader exit, and the owned leaders are reaped. Same-group survivors
receive SIGKILL; this does not reap arbitrary non-child descendants or contain
processes that escape the group.

Missing/partial journals, failed turns, nonzero client exits, and timeouts cannot
pass. Offline summaries reconcile the manifest's complete task/seed matrix:
missing or malformed result files remain failed cases in the denominator;
duplicate matrix entries and unexpected result directories are rejected.
Every issued direct or nested tool call needs one matching result in its own
turn. Missing results, duplicate identities/results and mismatched nested
parent/call identities cannot pass. Reusing IDs in a later turn is allowed;
a later result never fills a gap in an earlier turn. An interrupted nested
outcome also cannot pass, even when a matching result record exists.
Cases that issued codemode
remain in the first-program denominator even when their first result is missing;
unknown first-program validity remains distinct from failure and no codemode use.
The runner reserves 20 seconds of each 30-180 second case budget for
cleanup. It asks the server to shut down gracefully with SIGINT, then escalates
to SIGKILL if necessary. This reaps the owned server and client; it is not a
general descendant-process sandbox.

Results contain private model/tool output. Keep them in ignored scratch. The
runner replaces the supplied key in saved output, but cannot detect unrelated
secrets; use only synthetic inputs. It stores no credential file. Report per-case
results, not just aggregate success, and repeat before claiming improvement.

## Research informing the experiment

- [Anthropic programmatic tool calling](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling): output formats and code-local processing.
- [Cloudflare code mode](https://blog.cloudflare.com/code-mode/): documented generated APIs and tool composition.
- [OpenAI function calling](https://developers.openai.com/api/docs/guides/function-calling): clear definitions and result/error contracts.

These sources motivate hypotheses, not evidence that a particular change helps
ev's Lisp. Add capabilities only when actual traces identify a missing operation;
measure instruction changes separately from language changes.
