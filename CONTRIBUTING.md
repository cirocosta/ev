# Contributing

This guide applies to human and agent contributors. Read the
[architecture](docs/architecture.md) for the code map and system boundaries.
Run commands below from the repository root.

## Approach a change

Keep each change focused on one problem. Describe the current behavior, the
intended behavior, and how you will verify it. For a design or a large change,
write a plan and have a fresh reviewer critique it before implementation.
Afterward, get an independent review and resolve its findings.

Prefer the standard library and existing project patterns. Add a dependency
only for a strong reason. Avoid abstractions for one caller, and delete code
the design no longer needs. Split functions by responsibility; keep cognitive
complexity within the limit of 10 enforced by the Go linter.

Write short comments that explain why. Use lowercase in code comments, except
for names. Errors should explain what failed and what the user can do next.
Update documentation when behavior, configuration, or interfaces change.

## Design principles

### Sessions and the backend

A session is its event log. Change durable behavior through events and the
single fold in `sdk/go/event`. Do not introduce a second source of truth or
a session snapshot. Recovery must account for interrupted work; replay must
reconstruct the same durable state.

Give mutable state an explicit owner. Session state is coordinated under its
mutex; the terminal and viewer loops own their UI state. Run network, model,
and slow disk work outside those owners, then report results back. Never hold
the session mutex or block a UI loop while waiting for external work.

Process-wide state belongs to every session. Do not call `os.Chdir`,
`os.Setenv`, or change the umask for a session. Pass working directories,
environments, and dependencies explicitly. Keep cancellation and resource
cleanup with the component that starts the work.

### APIs and clients

The server owns execution; clients send requests and present events. Keep
transport, session behavior, and presentation separate. Closing a client must
not terminate its session.

Treat request shapes, event payloads, and replay cursors as contracts. Check
both the Go client and Rust client when changing the protocol. Preserve
reconnect behavior and distinguish accepted work from completed work. A lost
response does not prove a mutation failed; retry only when its semantics make
that safe. See the [HTTP API](docs/http-api.md).

### Viewer and terminal

Keep rendering responsive and idle clients idle. Do not perform blocking I/O
or repeatedly scan full histories in rendering paths. Derive displays from
events and session summaries; keep caches subordinate to their source data.
Measure changes to hot paths instead of assuming a refactor is faster.

In the viewer, keep protocol folding in `ev-protocol`, transport in `ev-client`,
and UI behavior in `ev-view`. Route animations through `perf::animate` so idle
frame tests can detect unnecessary work.

### Tools and integrations

Tools run on the session's machine with that account's access. Check
permissions before effects, preserve session isolation, and make ownership of
files, subprocesses, and connections clear. A project workspace is not a
security sandbox.

Keep optional integrations lazy: unused browser, computer, voice, or model
features should not create background work. Separate provider-specific
protocol details from session behavior. Treat interrupted external operations
as potentially incomplete, and preserve enough evidence for recovery.

## Build and run

Install the prerequisites in [Install](docs/install.md#prerequisites): Go from
`go.mod`, Git, Make, and a C compiler for race tests. Rust and Cargo build the
viewer and visual helpers; `view/rust-toolchain.toml` selects their toolchain.
Viewer builds also need the platform GUI libraries listed in that guide.

Install `golangci-lint` v2, built with a Go version compatible with this module,
and put it on `PATH`. The check targets do not install it.

### Experiments

Use a scratch install for branch builds. Do not replace the binary used by a
running personal or shared server: a later restart could load your branch.

```sh
GOBIN=/tmp/ev-check/bin make install
export EV_STATE=/tmp/ev-check/state
export EV_HOME=/tmp/ev-check/home
mkdir -p "$EV_HOME"
printf '%s\n' '{"tailscale": false}' > "$EV_HOME/settings.json"
/tmp/ev-check/bin/ev serve --tailscale=false
```

Use unused scratch paths when running multiple experiments. `make install`
builds the viewer on macOS when Cargo is available and the validator wherever
Cargo is available. Add `INSTALL_VIEW=` to skip an unchanged viewer; add
`INSTALL_VALIDATE=` for a Go-only install. On Linux, build the viewer explicitly
with `GOBIN=/tmp/ev-check/bin make view-install`.

In another terminal, use the same state and settings paths:

```sh
export EV_STATE=/tmp/ev-check/state
export EV_HOME=/tmp/ev-check/home
/tmp/ev-check/bin/ev --permissions ask
/tmp/ev-check/bin/ev view
```

Configure [provider access](docs/providers.md) before running model turns.
Ctrl-C stops the foreground server; `/tmp/ev-check/bin/ev stop` with the same
variables also stops it. Separate state paths do not sandbox tools. Keep paths
short because macOS limits Unix socket paths. For remote changes, verify with
a second test server you control using [remote setup](docs/remote.md).

## Go modules and the single executable

The Go targets run separately in the root, `sdk/go`, and `cli` modules with
`GOWORK=off`. A root `go test ./...` does not include the two nested modules.
Use the Make targets before submitting a change.

`make check` also checks module boundaries and builds an external SDK consumer.
See the [SDK guide](sdk/go/README.md) for client usage and stream behavior.

The repository contains three Go modules:

| Directory | Responsibility | Allowed ev dependencies |
|---|---|---|
| `.` | Server, provider integrations, installer, and binary composition | SDK and CLI |
| `sdk/go` | Public HTTP client, API types, and the event fold | None |
| `cli` | Commands and terminal presentation | SDK |

`cmd/ev` assembles the client and server into one `ev` executable. The CLI
uses the public SDK for session operations. Server construction and local
host facilities stay in the root module. The SDK and CLI must build without
importing root implementation packages, including through test dependencies.

The workspace file selects all three local modules during development.
Checkout-local replacements also support builds with the workspace disabled:

```sh
GOWORK=off go build -o bin/ev ./cmd/ev
make check-modules
```

`make check-modules` checks the production and test dependency closure of
each client module, builds both independently, and builds a temporary
external consumer of the SDK. It also checks that the SDK manifest has no
replacement directives or dependency on the root module. This guard is
necessary because nested modules with the same repository path can still
import root `internal` packages.

Installation remains checkout-based: use `make install`, or build
`./cmd/ev` directly when a worker bundle is unnecessary. The local module
requirements currently use `v0.0.0` placeholders with relative replacements.
Versioned `go install github.com/cirocosta/ev/cmd/ev@VERSION` is not supported
by that development configuration.

Before publishing consumable versions, release `sdk/go/vX.Y.Z` first, then
`cli/vX.Y.Z` requiring that SDK version, then the root module requiring both
published versions. Replace the placeholders and remove checkout replacements
from published manifests. The SDK must remain usable without the root module
or repository-relative replacements. This sequence does not require separate
installed binaries or independently scheduled releases.

## Tests

Test what can break: event folding, recovery, concurrency, resource cleanup,
and security boundaries. Prove a bug with a failing test before fixing it.
Avoid tests that merely restate the implementation. Use deterministic fixtures
for ordinary tests and opt into real external services separately.

```sh
make fmt check test          # required: formatting, vet, lint, race tests
make test-short              # faster iteration; does not replace make test
make view-check view-test    # required after changes under view/
go test -race ./internal/session -run TestName  # replace TestName
```

Verify changed runtime behavior with the scratch build. Report the platform and
what you actually exercised; passing mocks or cross-compilation does not prove
live behavior on another OS.

For integration changes, run the relevant opt-in check:

| Component | Check |
| --- | --- |
| Diagram repair | `GOBIN=/tmp/ev-check/bin make validate-install`, then `EV_VISUAL_TEST_HELPER=/tmp/ev-check/bin/ev-validate go test -v ./internal/agent -run TestDiagramRepairWithInstalledHelper` |
| Visual helpers | `cd view && cargo test -p ev-validate -p ev-visuals` |
| Browser | `EV_BROWSER_TEST_CHROME=/absolute/path/to/chrome go test -v ./internal/browser` |
| macOS computer | `EV_COMPUTER_TEST_LIVE=1 go test -v ./internal/computer -run '^TestComputerLiveFixture$'` |
| macOS packaging | `make macos-app macos-test` |

Browser checks require installed Chrome or Chromium and a working sandbox.
Use local fixture pages and disposable profiles. Computer checks need a usable
macOS desktop, Swift, and the [OS permissions](docs/browser-and-computer.md#computer);
they move the pointer and take focus, so run them only when the desktop is free.
Missing integration prerequisites mean that coverage remains unverified.

## Performance

Performance is part of correctness for interactive paths. Compare the same
workload before and after a change, on the same machine and build settings.
Measure latency and allocations, and retain results that explain the tradeoff.
Do not infer a speedup from fewer lines, a new abstraction, or one noisy run.

```sh
go test ./internal/session -run '^$' -bench BenchmarkInfo -benchmem -count=5
make view-perf              # required after changes under view/
```

Choose the Go benchmark that exercises the changed path. `make view-perf`
builds the viewer with instrumentation, measures model work and real frames,
and compares results against `view/perf-baseline.json`. Run frame benchmarks
on a quiet macOS machine with a working GUI session. Headless tests do not
establish real font or frame performance. Include the performance table in the
PR; an `UNVERIFIED` result needs a quiet rerun before claiming it passed.

`make view-perf-baseline` rewrites the baseline. Use it only for an intentional,
explained change in expected performance, and commit the reason with the data.
Do not raise budgets to hide a regression. See the [Makefile](Makefile) and
[benchmark harness](view/crates/ev-view/src/bench.rs) for focused runs and profiling.

## Submit a contribution

Keep commits focused. Use lowercase `area: summary` subjects, at most 50
characters, and wrap bodies at 72 characters. Preserve proper names.

A PR should explain the problem, resulting behavior, and relevant design
choices. Include the checks you ran, their results, and any remaining gaps.
For performance changes, include before/after measurements. Keep unrelated
cleanup and generated build artifacts out of the diff.

## Milestone selection evaluation

The ordinary companion tests check publication and recovery with scripted model
replies. To also evaluate milestone selectivity against a real Codex model:

```sh
EV_COMPANION_TEST_MODEL=gpt-6-luna go test -v ./internal/session -run '^TestCompanionMilestonesLive$' -count=3
```

This opt-in test makes paid model calls using the read-only Codex CLI login in
`$CODEX_HOME` (default `~/.codex`). It records synthetic work in temporary sessions,
not real edits or commands. It checks quiet intermediate batches, a consolidated
outcome, no duplicate after routine verification, a material blocker, and a
completed documentation goal. Inspect the logged summaries and milestones too;
counts alone do not establish semantic quality. Model results can vary, so this
is an evaluation, not part of the deterministic default suite.

