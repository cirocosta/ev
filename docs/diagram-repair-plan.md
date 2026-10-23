# Automatic diagram repair implementation plan

## Goal

The native harness checks completed final answers, asks the model to repair invalid visual blocks, and records amber transcript feedback. No viewer connection is required. Corrections append to history; nothing rewrites prior answers.

## Validation boundary

Add a headless Rust `ev-visuals` library and `ev-validate` binary, reusing ev-mermaid and extracting deterministic SVG preparation from ev-view. The viewer and helper must share SVG acceptance rules and bundled fonts. Use pulldown-cmark for closed fenced mermaid/svg extraction (case-insensitive first language token, including nested fences). No GUI, raster allocation, filesystem resources, runtime downloads, or shell invocation.

Protocol: bounded single JSON request on stdin `{ "version": 1, "markdown": "..." }`; response `{ "version": 1, "blocks": [{ "index": 1, "language": "mermaid", "source": "...", "error": "..." }] }`. Index counts visual fences; valid blocks have empty error. Nonzero exit, missing helper, invalid protocol, timeout, and infrastructure failures mean validation unavailable, never invalid model content. Deterministic source-dependent complexity/safety limits are content errors that the model may simplify. The Go client bounds Markdown and stdout/stderr at 2 MiB each, diagnostics at 4096 bytes, and execution at five seconds; the helper bounds wire input at 4 MiB and visual blocks at 64. Helper is resolved beside the trusted ev executable, not PATH or the workspace. Install/build targets explicitly build/install the helper on backend platforms; document source-build prerequisites.

## Persisted contract

Event type `diagram.repair`, payload `diagram_repair`:

- `turn`: active turn identity
- `target`: SHA-256 hex of original complete assistant message text
- `message_seq`: original assistant event sequence, remapped on forks
- `replacement_seq`: recorded corrected assistant event sequence on success
- `block`: one-based visual block ordinal in that message
- `language`: mermaid or svg
- `attempt`: 1 or 2, bounded across the whole turn
- `status`: requested, corrected, stopped, unavailable
- `diagnostic`: actionable bounded reason
- `source`: original failing diagram source on requested events

The fold validates event transitions and adds only requested feedback to model conversation as a clearly labeled harness instruction. Terminal outcomes and turn end close that derived instruction in place as historical context, without changing conversation indices or original assistant answers. They do not create additional synthetic messages. Both language folds count the same requested entries. Session host rejects stale turn callbacks. Turn-end closes pending work as interrupted in clients; no second snapshot or mutable repair authority. Forks remap explicit message references; compaction must not corrupt message indices or duplicate instructions.

## Agent behavior

Validate final assistant responses without tool calls after normal commentary continuation. Work runs outside the session lock with timeout/cancellation. Repair one bound block at a time, at most two extra provider requests total per turn, tools omitted and unexpected tool calls rejected without execution. Include exact diagnostic, source, language, and target in feedback. Require exactly one replacement visual of the same language; validate it before success. Stop on identical invalid source, empty/malformed repair, exhausted budget, steering, or cancellation. Persist attempts and outcomes. Preserve provider usage and call timings for repairs. Ordinary tool execution is unchanged. External runtimes remain explicitly out of scope until they support this continuation contract.

## Transcript

Decode repair events as turn notes with a generic warning icon and amber text, distinct from user and assistant. Requested: “Diagram needs correction · fixing automatically”, plus diagnostic and attempt. Outcome: “Diagram corrected automatically” or “Diagram could not be corrected automatically”; retain source/details. Prefer small append-only rows first, rather than history replacement or complex supersession. Ended turns must never retain a live “fixing” label.

## Verification

Failing regression tests first for invalid final answers, protocol failure classification, event replay, budget enforcement, tool rejection, steering/cancellation, malformed/multiple replacements, and validator extraction parity. Test SVG security boundaries using the existing cases after extraction. Run make fmt check test, Rust checks/tests, performance checks for touched view paths, scratch install and local/remote live tests. Independent design and final review; fix findings before opening a PR. Never install over the user's running binaries.
