# Session activity and machine health

Return to [Use the viewer](viewer.md) for navigation and editing shortcuts.

## File read activity and editor changes

Filenames turn blue after successful session `read_file` calls, including reads
inside code mode. Three fixed shades distinguish one, two to four, and five or
more reads. Hover a file for its path, read count, and latest turn and returned
line range when recorded. The tooltip floats above the tree without moving rows;
Git badges keep their own colors. Listings, searches, failed reads, and files
opened manually in the viewer do not count. Reads belong to the selected session,
not its child sessions or a separately browsed skill.

The editor colors line numbers relative to Git HEAD, including unsaved edits:
green for additions, amber for replacements, and a red gutter mark beside the
nearest surviving line for deletions. Reads never color editor lines. The Git
baseline refreshes on load, save, and live turn completion without replacing an
unsaved draft. Non-Git files or unavailable baselines have no change markers.

## Programs in the transcript

Code-mode programs show a compact returned-value preview on one activity line.
Choose **(…)** to inspect source, or open the row to inspect its returned value.
**Source** and **Value** replace the same body rather than stacking two blocks.
JSON strings read as text; other JSON values retain their structure when opened.
Failed, interrupted, and skipped programs retain their normal status.

The source preview folds long strings and deeply nested forms without executing
or interpreting them. **Full source** restores their original text, within the
normal output display cap. **Copy source** and **Copy value** copy the exact
originals, independent of folding and display limits. If source delimiters cannot
be matched conservatively, the viewer shows original source with a notice; this
is not a judgment about whether the evaluator accepted the program.

`ev-view program-demo` opens an offline synthetic feed for native visual review.
It does not execute its example programs or connect to a session server.
Native macOS captures show the [compact rows](images/programs/compact.png),
[folded source](images/programs/source.png),
[structured value](images/programs/value.png), and
[narrow inspection](images/programs/narrow.png). Their values and durations are
synthetic fixtures, not measurements.

## Machine health and running commands

Open a machine from the sidebar or command palette to inspect its sessions and
host report. The report includes the server build and available host metrics.
Disconnected machines can retain last-known information; check connection status
before treating that information as current.

The disk row describes the filesystem containing the server data directory, not
the viewer computer or every mount. It shows used, total, and available capacity;
hover for the server path. Unavailable measurements read **not reported**.
**Configured providers** lists server-reported adapters, models, authentication
configuration, and configuration problems. This is not a live access check:
credentials and connectivity are not verified, and external CLI authentication
state is unknown. Failed polls retain last-known provider information.

**Provider calls** shows server-local RED metrics by provider, model, and requested
effort, with exact second-resolution 15-minute or one-hour rolling windows.
The shared-scale chart shows rolling p99 for the same selected window at one-minute
endpoints, including the current table value. Hover for endpoint time, window,
observed exposure, successful sample count, and completeness. It is not per-minute
p99. Idle minutes can retain valid p99; missing observations remain gaps, not zeros.
Rates use actual exposure; startup exposure can be partial. Durations are
nearest-rank observed integer-millisecond samples for successful logical calls,
including retries and compaction; p95 needs 20 successes and p99 needs 100.
If bounded duration capacity omits any sample in a window, its latency values are
unavailable rather than biased estimates; counts and error ratios remain accurate.
Cancellations are separate from errors. Metrics reset on server restart. External
Claude Code runtime calls are not instrumented.

The machine's **Running commands** section groups activity by owning session.
Command details can include the PID, elapsed time, memory, CPU time, and live
process-group count. A command can remain **In background** after its original
process exits if descendants are still running. Open its session for the full
command and output. See [Remote](remote.md) for connecting machines.

## Synthetic native previews

These previews use synthetic fixtures, not live measurements:
[files, light](images/session-read-activity-light.png),
[files, dark](images/session-read-activity-dark.png), and
[machine metrics](images/machine-provider-metrics.png).
