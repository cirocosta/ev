# Harness-aware session tools: verification

These are native macOS captures of a disposable ev server and viewer, not
mockups. A scripted loopback Chat Completions provider emitted deterministic tool
calls; the actual server, agent loop, tools, journal fold, HTTP client, and GPUI
viewer executed them. This verifies harness behavior, not a real model's ability
to choose the right tools.

## Captures and recorded results

![Native coordination and mandatory approval](coordination.png)

![Attributed peer delivery in the active worker](peer-message.png)

- `coordination.png`: five delegated workers, the native session tools, two
  five-recipient sends, captured-context sections, and a mandatory unrelated read
  approval while the session is in full-access.
- `approval.png`: an unedited 1100 x 170 pixel crop of that frame, starting at
  x=340, y=635. The complete frame shows the permission mode.
- `peer-message.png`: worker A received attributed peer data within turn 1. It is
  a session-message note, not a user bubble. A later synthetic user-input
  continuation starts turn 2; the peer message was not delivered twice.
- `proof.json`: actual receipt IDs and assertions from the scratch run. The retry
  returned the same five IDs with `duplicate=true`. One active worker made two
  model requests in its existing turn; four idle workers stayed asleep. After an
  explicit user-input fixture, worker A still had exactly one peer delivery.
- `context.json`: the actual `session_context` overview result and its public
  source reference. It distinguishes the captured request boundary from later
  events. Its context digest covers provider-neutral instructions, messages, and
  tool schemas, not HTTP framing or image bytes.
- `evidence.json`: the actual public shell-result record shared with all five
  workers. The command prints a fixture marker; it is not a test-suite result.

The complete captures are 1440 x 900 pixels, downsampled from a 2x native window
without its shadow. No text was substituted or redacted. All conversation data
is synthetic. The binaries, HOME, provider configuration, credentials, state,
and working directory were private scratch resources. Background integrations
were disabled. No installed ev binary or personal server was replaced.

The passive worker read left its journal's SHA-256 unchanged. The unrelated
read was denied through a recorded required approval. The scratch workspace
remained empty. The disposable viewer, provider fixture, and server were stopped
after the evidence was captured.

## Regression coverage and independent review

Independent plan, Go, Rust/UI, and final-delta reviews were completed. Actionable
findings were reproduced with focused regressions before their causal fixes:

| Invariant                                                             | Regression                                                                                      |
| --------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| Approval cannot follow an alias to a replacement machine              | `TestPinnedReadRejectsRouteRetargetedDuringApproval`                                            |
| An accepted message fits a delivery batch and cannot starve the inbox | `TestAcceptedMailMustFitOneDeliveryBatch`                                                       |
| A retry cannot change the evidence machine                            | `TestRetryEvidenceMachineIdentityIsNotDropped`                                                  |
| Encoded pages remain bounded and cursors advance                      | `TestPublicProjectionFitsEncodedBudget`, `TestContextGeneratedMessageAndToolPagesAlwaysAdvance` |
| Rust rejects a changed canonical envelope atomically                  | `tampered_context_receipt_is_rejected_before_delivery`                                          |

Additional tests cover passive interrupted/torn logs, required approvals in
full-access and child relays, lost responses and partial fan-out, frozen evidence
after source deletion, replay and forks, actual captured native requests,
compaction provenance, and the 20/21 subagent boundary. Boundary tests prove that
active delivery waits for in-flight model/tool work and extends the same turn;
idle receipt does not claim control, clear pauses, or schedule work.

The shared `ev-protocol/tests/fixtures/mail.json` is validated against Go's
canonical envelope and Rust's matching serializer, including HTML, Unicode
separators, control characters, routing metadata, and typed evidence. GPUI tests
also check the peer note at a narrow width with an 8-KiB unbroken body and a
255-byte machine name.

## Reproduce the scratch fixture

[`fixture.py.txt`](fixture.py.txt) is the exact, unformatted script used for the
recorded run. It is retained as evidence, not installed or run by the test suite.
From the repository root on macOS:

```sh
mkdir -p .agi.local/bin
go build -trimpath -o .agi.local/bin/ev ./cmd/ev
cp docs/screenshots/session-tools/fixture.py.txt .agi.local/smoke.py
python3 -u .agi.local/smoke.py .agi.local/bin/ev
```

The script prints its disposable scratch directory, then waits at the required
approval so the viewer can be inspected. In a second terminal, set `scratch` to
that printed directory and run `touch "$scratch/deny"`. This denies the synthetic
unrelated read and runs the independent user-input fixture. After the assertions
and optional viewer inspection, run `touch "$scratch/stop"` to shut down the
private server and provider. Do not point a personal viewer at this state without
using the same private HOME, EV_HOME, and EV_STATE. Raw provider requests and logs
stay in scratch; they are deliberately not published here.

## Check results

| Check                                                 | Observed result                                                                                                              |
| ----------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- |
| `go vet ./...`                                        | Passed                                                                                                                       |
| `golangci-lint run ./...`                             | Passed, 0 issues                                                                                                             |
| Full serial Go race suite                             | Passed, 39 packages; 18 opt-in/platform tests and one HUP subtest skipped                                                    |
| `cargo fmt --check` and all-target/all-feature clippy | Passed                                                                                                                       |
| Full Cargo suite                                      | 1613 passed, 0 failed, 4 intentionally ignored                                                                               |
| Release viewer and scratch Go builds                  | Passed                                                                                                                       |
| Scratch runtime fixture                               | Passed; recorded results above                                                                                               |
| Viewer performance                                    | Failed against the historical baseline on both rebuilt base and feature; [full tables and focused follow-up](performance.md) |

## Reproduce the checks

From the repository root:

```sh
go vet ./...
golangci-lint run ./...
TMPDIR=/private/tmp go test -v -race -p 1 ./... -count=1
```

Use the physical temporary-directory path on macOS: the existing experiment
fixture compares `pwd` with its temporary path, and `/var` is a symlink there.
One earlier parallel run also hit the existing Claude subprocess-cleanup test;
it passed in isolation and in the complete serial race run.

From `view/`, with a private Cargo target:

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
cargo build --release -p ev-view --features perf
```

Run the resulting `ev-view perf` separately on a quiet macOS desktop with private
HOME/EV_HOME/EV_STATE paths. Never rewrite the baseline to make a check pass.

Live paid-provider selection, live remote-machine execution, and unrelated opt-in
browser/computer/voice integrations are not established by this fixture. Remote
routing and failure semantics are covered by local multi-server and alias tests.
Public projections are not secret detectors, and the existing account/device API
is not a cryptographic model-session sandbox.
