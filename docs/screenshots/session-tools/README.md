# Harness-aware session tools: verification

These are native macOS captures of a disposable ev server and viewer, not
mockups. A scripted loopback Chat Completions provider emitted deterministic tool
calls; the actual server, agent loop, tools, journal fold, HTTP client, and GPUI
viewer executed them. This verifies harness behavior, not a real model's ability
to choose the right tools.

The captures were refreshed after integrating main revision `0a343a9` into
feature parent `5dc7ad6`. This is the integrated working tree, not either parent
alone. [`build.json`](build.json) pins 68 changed source files, the fixture, and
the private binaries used below. The canonical SDK `prompt` event owns prepared
instructions, tool definitions, and native-request provenance; `BodyRef` shares
unchanged definitions within a turn. Context pages can pin the capture sequence.
There is no parallel `model.context` store. [`validation.json`](validation.json)
records artifact checksums, parsed test totals, and the failing/UNVERIFIED
performance status without publishing raw runtime or test logs.

The six native tools are `session_self`, `session_list`, `session_read`,
`session_send`, `session_attention`, and `session_context`. Discovery defaults to
the session tree; account-wide listing and unrelated reads require approval even
in full-access. Receipt acceptance does not mean consumption. Mail reaches an
active session only at a safe model/tool boundary, in the same turn; receiving
mail does not wake an idle session. The subagent limit is 20.

## Captures and recorded results

![Native coordination and mandatory approval](coordination.png)

![Attributed peer delivery in the active worker](peer-message.png)

- [`coordination.png`](coordination.png): five delegated workers, the native session tools, two
  five-recipient sends, captured-context sections, and a mandatory unrelated read
  approval while the session is in full-access.
- [`approval.png`](approval.png): an unedited 1100 x 170 pixel crop of that frame, starting at
  x=340, y=685. The complete frame shows the permission mode.
- [`peer-message.png`](peer-message.png): worker A received attributed peer data within turn 1. It is
  a session-message note, not a user bubble. A later synthetic user-input
  continuation starts turn 2; the peer message was not delivered twice.
- [`prompt.png`](prompt.png): main's existing prompt inspector shows the canonical prepared
  definitions. Metadata-only native captures do not create duplicate definition
  revisions. The exact outgoing-request metadata is separately exposed by the
  native tool over that same prompt record.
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
compaction provenance, and the 20/21 subagent boundary. Integration review also
reproduced and fixed loaded/stored mail sync failures, false duplicate acceptance
from uncertain writes, passive reads of uncertain tails, loss of unloaded turn
outcomes, and fork expansion of metadata-only captures. The fork regression held
a 208233-byte source whose old materialization grew to 78843894 bytes; the fix
keeps definition revisions without source-request metadata. SDK-only HTTP tests
and the external-consumer check cover the public transport without server imports.
Pinned capture paging and shared prompt definitions have Go/Rust regressions.
The integration regressions are:

- `TestLoadedMailRequiresSyncBeforeAcceptance`
- `TestMailRetryAndPassiveReadExcludeUncertainTail`
- `TestStoredMailDuplicateRequiresSuccessfulDurabilityConfirmation`
- `TestStoredMailPreservesPreviousTurnOutcome`
- `TestForkDoesNotExpandMetadataOnlyPromptCaptures`
- `TestNativePromptCapturesShareDefinitionsAndPinPages`

Boundary tests prove that
active delivery waits for in-flight model/tool work and extends the same turn;
idle receipt does not claim control, clear pauses, or schedule work.

The shared `view/crates/ev-protocol/tests/fixtures/mail.json` is validated against Go's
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
GOWORK=off go build -trimpath -o .agi.local/bin/ev ./cmd/ev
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

| Check                                                 | Observed result                                                                                                                     |
| ----------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `make check`: module boundaries and vet               | Passed                                                                                                                              |
| `make check`: all three module linters                | Passed, 0 issues                                                                                                                    |
| Full serial Go race suite                             | Passed, 45 packages; 18 opt-in/platform tests and one HUP subtest skipped                                                           |
| `cargo fmt --check` and all-target/all-feature clippy | Passed                                                                                                                              |
| Full Cargo suite                                      | 1727 passed, 0 failed, 4 intentionally ignored                                                                                      |
| Release viewer and scratch Go builds                  | Passed                                                                                                                              |
| Scratch runtime fixture                               | Passed; recorded results above                                                                                                      |
| Viewer performance                                    | Historical gate failures on base and integrated head; base also load-UNVERIFIED. [Full tables and paired follow-up](performance.md) |

## Reproduce the checks

From the repository root:

```sh
make check
for module in . sdk/go cli; do
  (cd "$module" && TMPDIR=/private/tmp GOWORK=off go test -v -race -p 1 ./... -count=1) || exit
done
```

Use the physical temporary-directory path on macOS: the existing experiment
fixture compares `pwd` with its temporary path, and `/var` is a symlink there.
One earlier parallel run also hit the existing Claude subprocess-cleanup test;
it passed in isolation and in the complete serial race run.

From `view/`, with a private Cargo target:

```sh
export CARGO_TARGET_DIR="$(mktemp -d /tmp/ev-view-check.XXXXXX)"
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
