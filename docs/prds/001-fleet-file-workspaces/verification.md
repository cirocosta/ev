# Verification and delivery matrix

This is the execution gate, not a claim that future tests have passed. Run on
this Mac with private synthetic files, local loopback servers and isolated
state. Do not test mutations against the user's real fleet or personal files.

## Evidence classes

- Source inspection establishes a code path, not live behavior.
- A regression that fails before a fix and passes afterward establishes the
  selected case, not every UI state or platform.
- Headless geometry does not establish native fonts, painted ellipsis or frames.
- Local loopback tests establish origin/routing behavior locally, not remote
  deployment or Linux runtime semantics. Mark those platforms UNVERIFIED.
- A prior commit's CI, capture or test result is not proof for a changed candidate.
- Missing collection or an incomplete watch is not proof that no file exists.

## V-PLAN: Honest draft availability

| Case                                          | Expected behavior                                                  |
| --------------------------------------------- | ------------------------------------------------------------------ |
| Enter then exit Plan without a prompt/file    | No document link or availability promise; no file creation         |
| Existing draft after off                      | Verified link opens the actual editable document                   |
| First replay with historical on/off/turns     | One final availability check, no replay storm                      |
| Workspace becomes ready                       | Failed/unverified availability can refresh                         |
| Live turn creates draft, mode on or off       | Recheck makes the actual draft available                           |
| Not found versus permission/transport failure | Distinct missing versus check-failed UI                            |
| External create/delete                        | Explicit recheck updates state; dirty text is not replaced         |
| Two refreshes during a blocked response       | One active read + one queued read; superseded result not published |
| Reset/client replacement                      | Old result cannot update current availability                      |
| Reset and replay completion in one batch      | Generation invalidates immediately; final context checked once     |
| Ordinary file editor already dirty            | Probe does not touch editor target, operation or buffer            |

Preserve the current red tests in the fix: unconditional `planning-document`
and false `/plan off` notice. Remove their unused import; do not commit a claim
of repair while those tests still fail. Add native missing/available/failed
states after the focused tests pass.

## V-AUTH: Origin and access

Test trusted local and authenticated loopback connections; missing/wrong
credentials; owner admission refusal; capability revocation; forged client IDs;
machine A/B with identical displayed paths; endpoint replacement; root/path
replacement; traversal and encoding ambiguity; symlink/parent swaps; managed
workspace readiness/removal and pod-versus-host authority.

Every API effect must remain inside its synthetic fixture scope. Verify source
and destination machine identities independently for transfers. Do not treat
an explorer cwd as the authorization boundary or a client-ID prefix as proof
of a human principal. Do not claim to sandbox same-account processes.

## V-SAVE: Immediate saves, concurrency and metadata

- Save a skill and a workspace file while the associated session runs, without claim/stop.
- Save from a standalone file surface with no AI session.
- Open the same skill from two sessions; prove shared origin and conflict behavior.
- Race two participating human saves, an agent tool and an external writer.
- Detect changed content, identical-byte replacement, replaced inode/path and stale destination.
- Preserve later typing while a snapshot saves; acknowledge only the saved snapshot.
- Exercise denied/read-only/special-file/too-large/unsupported-encoding cases before misleading UI.
- Prove ordinary modes and promised metadata or refuse unsupported cases before publication.
- State the external-writer check/rename race guarantee exactly; do not equate a process mutex with OS-wide CAS.

## V-FAILURE: Effect certainty and operation evidence

Fault-inject before staging, during write, before publish, after publish, during
file/directory fsync, while recording outcome and while returning the response.
Restart the isolated server at each durable boundary. Test operation-ID reuse
with equal versus changed payloads, retention expiry, duplicate requests,
destination collision, partial recursion and cancellation.

Expected: known success is not repeated; known non-effect may be retried only
under the operation contract; unknown outcome stays unknown until reconciled.
Never blindly retry because a client timed out. Optional session attribution
failure must not relabel a committed filesystem write as rolled back.

## V-RECOVERY: User text survives

| Transition                                     | Required result                                                      |
| ---------------------------------------------- | -------------------------------------------------------------------- |
| Save conflict / denied / unsupported / unknown | Exact draft retained with actionable state                           |
| Failed reload                                  | Existing draft/baseline preserved                                    |
| Navigate, close, move, merge or evict          | Dirty guard or recoverable explicit action                           |
| Viewer crash/restart                           | Private recovery record restores exact text and origin               |
| Offline or removed machine                     | Recover locally; never save to another origin                        |
| Two viewers                                    | Lease/conflict handled; one cannot silently erase the other's record |
| Corrupt/oversized record or store failure      | Bounded failure; no crash or false "saved" state                     |
| Successful older snapshot                      | Do not delete recovery for newer typing                              |
| Explicit restore/discard                       | No automatic remote mutation; only the owned record affected         |

Include Unicode, multiline content, empty files, unsaved new files, large drafts
at the supported bound and failed persistence. Logs/captures must not leak
recovery contents or credentials. "Copy draft" is a fallback, not the test pass.

## V-FS: Explorer and operation matrix

For create, mkdir, rename, move, copy, patch and delete: success; missing parent;
existing destination; no-clobber/explicit overwrite; replaced source; permission
change; dirty open buffer; concurrent reader/writer; stale listing; partial
batch; lost response; unknown operation status; case-only rename; Unicode and
non-UTF-8 path handling under negotiated codecs; symlink versus target; hard
links; ACL/xattr/mode limits; unsupported special types.

Permanent-delete confirmation must show machine/full target/recursive scope
and invalidate on replacement. Cross-machine move proves destination content
before a separately confirmed source deletion. No trash subsystem is needed.

## V-SCALE: Large trees, search, transfer and watches

- More than one directory page and the legacy 2,000/50,000 entry boundaries.
- Mutation between pages; invalidated cursor; hidden/ignored/link filters; no silent omissions.
- Huge/deep trees and unsupported entries without unbounded recursion or UI allocation.
- Bounded text/content search, partial results, cancel, timeout and continuation.
- Binary and large-file range/stream transfer, checksums, resume identity, cancellation and memory limits.
- Slow or disconnected source/destination, staging cleanup and uncertain publication.
- Watch overflow/reconnect/rescan, coalesced events and dirty-buffer protection.
- Idle viewer/server behavior: no repeated reads, scans or render-time I/O without a trigger.

Choose concrete budgets in T-102, measure the same workload/profile and record
results. Do not raise existing budgets merely to hide a regression.

## V-LAUNCH: File launch and cwd

Test from a non-viewer cwd with relative file, absolute inside-cwd file and
absolute outside-cwd file. Explorer always starts at the captured invocation
cwd, while the editor opens the explicit target. Test spaces, `--`, leading
dashes, reserved-command names, symlinks, missing targets, directories, existing
native viewer reuse, asynchronous failure and mixed remote profiles.

Assert no session creation/model request for a standalone file launch. Keep
`ev view DIR [--resume ID]` working. A remote relative target uses an explicit
remote cwd, never local filesystem canonicalization or the GUI process cwd.
Lossless path support must be real or explicitly refused, not lossy conversion.

## V-WORKBENCH: Independent file/session surfaces

Open a session beside its own file and a foreign-machine file. Move/split/merge,
resize, background-open, close and restore; keep origin, draft, cursor/selection,
preview and focus. Test Cmd-W, Escape, save, find, vim commands, tab cycling,
palette context, composer focus and interrupt against the actually focused
surface. Narrow fallback retains both surfaces/drafts without hidden actions.

Test file-open drops separately from composer attachments and explicit remote
upload/copy targets. No implicit move/upload. A session continues after its UI
pane closes; a dirty file remains recoverable after its source session closes.

## V-FEED and V-THINKING

Apply every finding in the [feed contract](feed.md). Assert peer columns,
20-point ownership, body insets, right-edge containment and hanging indents at
local pane widths. Include pending/completed edit and three/four-call changes.
Preserve actual returned-line counts, success wording, failed-call/test labels,
agent ID navigation, true task ellipsis, two-step fork and composer footer modes.

Thinking covers all supported Markdown blocks, source copy, independent parent/
child selection, append/end/interruption/truncation, open/closed fold persistence,
cache work and safe resource boundaries. Opening formatted thinking must not
fetch remote images or render rich source implicitly. Reflow never grants tail
permission; one-shot Jump to latest remains one-shot.

The split-question gap remains unresolved until naturally reproduced. Test
actual two-pane cached layout, text edits, focus, next question and dictation
removal. Forced redraw success alone is not proof of the reported transition.

## V-NATIVE: Capture protocol

Use private native app bundles/state and synthetic fixture data. Do not operate
personal windows. Ask for desktop availability if needed. Freeze identical
fixture data for before/after, preserving an unchanged renderer baseline.

Record revision, any source overlay/dirty delta, executable hash, fixture hash,
scene/checkpoint, theme, dimensions in points, pixel scale, disclosure states,
scroll anchor, focus and hover. Re-sign private bundles after replacing binaries
and verify signatures before launch. Preserve rejected intermediate captures
with honest labels; they are not accepted after images.

Capture wide/light primary states, narrow and dark critical states, active and
background panes, save failures/recovery, file/session splits and CLI cwd. Use
actual native fonts and painted ellipsis checks. No performance or full-matrix
claim from a few still images. Preserve before evidence until review no longer
needs it; do not clean another session's workspace or user files.

## Direct runner commands and gates

Select narrow tests during iteration, then expand. Keep per-test output and
runner exit status attached to the invocation. Representative commands:

```sh
cargo test -p ev-view --bin ev-view --features perf,ev-gui/runtime_shaders -j2 planning_ -- --nocapture
cargo test -p ev-protocol --test planning -j2 -- --nocapture
cargo test -p ev-client -j2 -- --nocapture
cargo test -p ev-session -j2 files -- --nocapture
cargo test -p ev-server -j2 files -- --nocapture
cargo test -p ev-cli -j2 view -- --nocapture
cargo test -p ev-view --bin ev-view --features perf,ev-gui/runtime_shaders -j2 -- --nocapture
cargo clippy -p ev-view --bin ev-view --all-targets --features perf,ev-gui/runtime_shaders -j2 -- -D warnings
cargo fmt --all -- --check
scripts/check-crates.sh
make docs-check
```

Run component tests too when their code changes: `ev-view-ui`,
`ev-view-editor`, `ev-view-document` with runtime shaders on this Mac. Respect
repository `make check/test/view-check/view-test` gates and inspect their setup
before selecting feature flags. Fake-pod tests need `TMPDIR=/private/tmp` on
this Mac; known APFS non-UTF-8 fixture limitations are separate failures, not
permission to claim unsupported cases pass.

For the planning deliverable, run `agi prd validate` on the main PRD and
`agi text validate ... --max-issues 0` on every new document. Check document
lengths/local links and independent critique. Do not commit/push planning docs
as part of PRD creation without a separate scoped instruction.

## Handoff and delivery

Each implementation batch reports exact changed behavior/files, tests actually
run, revision, skipped/environment/platform gaps and independent review result.
Fetch/inspect `origin/main` before each batch and delivery. Integrate safely
without auto-stash/reset/history rewrites; revalidate affected evidence after
integration. Keep one writer and one shared-target build owner. Confirm push scope; verify
remote state before any retry after an uncertain response. GitHub publication,
review requests and merge are separate actions. An old approval does not grant
new filesystem effects, cleanup, fleet deployment or PR publication.
