# Computer control evidence for PR 615

These are observed results for disposable owned applications, not a guarantee
about every application, permission configuration or compositor. Native dispatch
alone is not proof of application state; the acceptance test reads state written
by the application independently of Accessibility/AT-SPI.

## Live acceptance

| Platform | Tool calls | Successful | Expected rejections |
| --- | ---: | ---: | ---: |
| macOS AppKit / AX | 49 | 47 | 2 |
| Linux GTK 3 / AT-SPI / X11 | 41 | 39 | 2 |
| Linux Qt 6 / AT-SPI / X11 | 41 | 39 | 2 |

Each scenario executes `ToolSet.effect -> ToolSet.execute -> ComputerTools ->
native adapter`, with actual OS access and PNG blob assembly. Each launches the
fixture through `computer.launch`, observes the new PID, discovers a window,
snapshots/finds controls, and verifies:

- semantic click increments the application's counter exactly once;
- `set_value`, select-all via `press`, and semantic `type` produce exactly
  `hé😀 replaced`, confirmed by both `get` and the application's saved state;
- `check` changes state; a repeated check reports a verified no-op;
- semantic scrolling changes the application's scroll position;
- explicit physical click increments the counter again, physical typing produces
  exact text, and physical scrolling changes position;
- screenshots decode, have positive dimensions/scales, and pass blob assembly;
- existing text over 4096 bytes can be omitted from observation and still cleared;
- 600 direct siblings are returned exactly once across bounded flat pages,
  including a usable ref and native `get` for row 550;
- graceful close ends the launched process.

Ordinary buttons reject `toggle` without activating. Linux also rejects
`!expanded` for an ordinary button with no expandable state. macOS rejects a ref
after the fixture changes its AX identity, then rediscovery succeeds. Physical
macOS typing also verifies emoji, combining marks, and a 4096-byte suffix.

Both Linux workflows run with Caps Lock and Num Lock enabled on the owned Xvfb.
Separate live checks prove X11 capture/input planning works without an
accessibility bus, and that macOS main-display capture reports 3024x1964 pixels
at 2x scale. Full desktop pixels were not retained. The documented macOS invocation with no artifact environment variable also
passes. An intentional assertion unwind after relaunch checks that the owned GUI process exits and temporary
scratch is released.

| Toolkit | Envelopes | Independent readbacks | Window capture |
| --- | --- | --- | --- |
| macOS | [calls](macos/calls.jsonl) | [readbacks](macos/readbacks.json) | [PNG](macos/window.png) |
| GTK | [calls](gtk/calls.jsonl) | [readbacks](gtk/readbacks.json) | [PNG](gtk/window.png) |
| Qt | [calls](qt/calls.jsonl) | [readbacks](qt/readbacks.json) | [PNG](qt/window.png) |

The JSONL files contain requests, effects, result envelopes, attachment metadata
and elapsed milliseconds. `windows` results retain only the owned fixture;
unrelated host windows are excluded. Images show only the fixture window.
Acceptance/diagnostic JSON files are retained alongside each transcript.

## Real ev session

A separately built `ev` server uses private `EV_STATE` and `EV_HOME` directories.
A live model uses only the `computer` tool and the owned fixture: all 14
calls succeeded. It verifies exact editor text and `Row 550` reached through
flat pages, stores the window attachment, and requests close. Process exit is
independently confirmed afterward. [Session proof](session-proof.json) records
the session ID, PID, call count and attachment hash. The public call/result export is [session-calls.jsonl](session-calls.jsonl),
the independent application state is [session-readback.json](session-readback.json),
and the stored attachment is [session-window.png](session-window.png).
The export excludes model replay/reasoning and credentials. Earlier attempts
are retained: [stopped read](session-stopped-read.jsonl),
[clarified delivery semantics](session-clarified.jsonl), and
[filter/argument recovery](session-before-filter-help.jsonl). They prompted
clearer tool help; they are not counted as clean final acceptance runs.
Unrelated host windows are omitted from public `windows` exports.

## Source and reproduction

[source-manifest.json](source-manifest.json) pins the exercised runtime and test
sources with SHA-256 hashes. Documentation/evidence-only edits do not alter
these hashes. The [native tool guide](../../computer.md) describes setup, current limits
and commands. The opt-in
[live test](../../../crates/ev-tools/tests/live_computer.rs) and
[fixtures](../../../crates/ev-tools/tests/support/) are included with this bundle.

macOS: arm64, Darwin 25.6, Swift 6.3.3, Rust 1.99.1. Linux: arm64 Debian 12,
AT-SPI 2.46.0, GTK 3.24.38, Qt 6.4.2, Openbox 3.6.1 and Xvfb 21.1.7, Rust 1.99.1.
The Linux container has its own D-Bus session/display and an init process; it
receives no host display socket. Swift formatting uses version 0.64.4.

## Review and regression checks

Independent design critique preceded implementation. Five implementation review
rounds examined immutable local source snapshots. Findings led to repairs for
input release after failure/stall, maximum ref protocol size, launcher/helper
kill-and-reap ownership, denied child traversal, independent X11 fallback,
capture coordinates, native identity reuse, oversized text editing, lock-key
handling, toggle/state predicates, and fixture cleanup after relaunch. Final
follow-ups reviewed the fixture repair, canonical scratch path and tool-help
clarifications. A further pagination review and repair addressed the GitHub
plan comment about inaccessible siblings beyond 500, including preserving the
cursor when cancellation arrives before a child read. These are local source
reviews, not
GitHub approval reviews.

Deterministic regressions cover session isolation, generation eviction, bounded
deep/rooted searches, cancellation, no replay after uncertain delivery, held-input
cleanup, worker/launcher reaping and strict argument admission. A real PNG over
8 MiB first failed session storage, then passed after aligning its cap with the
computer tool's 16 MiB limit. The session quota remains 128 MiB.

## Limits of this evidence

Global Wayland input and portal capture return `UNSUPPORTED`. Live permission
revocation was not performed on the host: AX-allowed/Screen-Recording-denied and
Accessibility-denied matrices remain unverified. Covered/minimized window and
multi-display live matrices were not exercised. The main-display scale was
checked, not a multi-display arrangement. No arbitrary-app compatibility claim
follows from these fixtures.

Full workspace testing has recorded failures outside the changed computer path:
parallel provider timing assertions, remote discovery without a working
Tailscale connection, and a non-UTF-8 path test on this host. A Linux run of
`ev-session` recorded two failures in unchanged origin tests (466 passed,
5 ignored); the new large-PNG regression passed. These failures have not been
baseline-compared and are not claimed to be pre-existing defects. Passing
focused/live checks do not make the entire workspace green.

Additional check outcomes: workspace strict clippy, crate boundaries, Rust format,
docs and Swift 0.64.4 lint pass. macOS computer unit tests pass (59), and the
computer adapter admission/blob/lock tests pass. Linux computer/tools tests pass.
On macOS the tools library passes (116, one ignored) with canonical `TMPDIR`;
without it, an unchanged shell test compares `/var` with `/private/var` and fails.
The lifecycle suite also recorded `stop_retains_final_process_output` failing.
One legacy helper-count test timed out during concurrent compilation and passed
when repeated without competing builds. Two broader serial runs were stopped
after stalls in unchanged process-group metrics and cancelled-pod tests.
None of those stopped runs is counted as a pass.
