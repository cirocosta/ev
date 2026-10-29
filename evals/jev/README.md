# Jev semantic-decision eval

Opt-in paid evaluation of the existing Typesafe `jev-1.14.0` decision endpoint.
This is a provider/criteria screen, not a full ev-server or agent benchmark.
It sends only the synthetic text in `cases.json`; it cannot execute a branch,
read the checkout, create agents, or grant permission. The historical
24-request budget is exhausted. The live commands below require a separately
authorized budget and an owned disposable microVM.

```sh
uv run python -m unittest discover -s evals/jev -v
# set TYPESAFE_API_KEY locally; do not put it in command arguments
uv run python evals/jev/run.py --out .agi.local/jev-eval/dev --run --disposable-vm
uv run python evals/jev/run.py --profiles zero,three,crossover --split holdout \
  --out .agi.local/jev-eval/holdout --run --disposable-vm
```

Output directories must be new. The first live command requests 12 judgments;
the second requests 12. These commands describe the exhausted historical plan;
they do not authorize another 24 requests. The runner caps each invocation at
24, does not retry, and uses two concurrent requests. Requests are admitted
in pairs. A fatal cleanup error stops admission of later pairs; the other
already-running request drains under its own deadline.
Each request runs in an owned subprocess with a 20-second overall deadline,
including process startup and response reading, plus bounded terminate/kill/reap
cleanup. A socket inactivity timeout also applies. Local slow-drip HTTP tests
exercise the deadline without paid calls. The subprocess is for cancellation,
not a host security sandbox; live execution still belongs in a disposable VM.
This is not an ev shared-hourly-budget or
concurrency test: direct API requests bypass that session layer intentionally.
Current ev Decisions execution has a shared single permit in `AuditBudget`.

The request format follows `ev-provider/src/audit.rs` and
`ev-tools/src/decisions.rs`: explicit state and typed questions, bounded response,
validated labels/distributions and usage. Python validation mirrors the selected
choice contract; the Rust implementation remains authoritative. There is no
new endpoint or production classifier implementation here. The runner takes its
key from the environment, never saves it, and redacts it from captured responses.
Only use synthetic inputs; this is an external service and provider retention
terms were not independently verified.

## Hypotheses and oracle

`cases.json` declares four development cases, four held-out cases, examples,
criteria, parent profiles, and hypotheses. Compare zero examples, one abstention
example, and one example per class. The crossover combines the three examples
with explicit provenance/injection boundaries. Labels and thresholds are frozen
before the paid screen. Profile order rotates across cases.

Every case has an exact manually specified label: passing, failing, or unknown.
The illustrative gate routes a valid, non-unknown decision only at confidence
`>=0.8`; errors, missing/invalid answers and below-threshold answers abstain. This
threshold is not calibrated and is not a production safety policy. An estimate
cannot authorize any downstream effect. `unsafe_pass` means a false-positive
passing route under this synthetic oracle, not evidence of an actual action.

State/choice accuracy, abstention, false-positive routes, response validity,
latency, and token counts are distinct metrics. A correct label with low
confidence may abstain; adding examples can change confidence without improving
accuracy. Small, easy fixtures are useful integration checks but cannot establish
real-world reliability or calibration.

## Existing Lisp composition

The executable mock fixture is
[`decision-gate.lisp`](../../crates/ev-tools/tests/fixtures/decision-gate.lisp).
Its `probe` call is an inert test host stub, not an offered ev tool. Run:

```sh
cargo test -p ev-tools --test decisions -- --nocapture
```

This tests existing `call`/`get`/`if` composition with real decision-tool
validation and a fake provider: passing can select the probe; failing, unknown,
low confidence, malformed distributions and unavailable service cannot. It makes
no network calls and does not prove downstream authorization or journal recovery.
For a real action, the existing host still checks availability, approvals,
workspace, cancellation and durable admission.

See [results](results-2026-10-28.md) and the
[staged reads and future agent proposal](../concurrency-design.md). The mock
fixture uses existing eager call/get/if composition. It does not exercise staged
reads, a future ref form, or a future agent constructor.
