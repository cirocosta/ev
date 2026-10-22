# Persistent companion sessions and sidebar milestones

## Goal

Give each root conversation a durable, separate, tool-free companion session. Its first responsibilities are the existing generated label and an evidence-linked milestone timeline. It consumes only consecutive new source batches and continues its own cache-friendly conversation. Do not modify the user's other worktree.

## Ownership and protocol

- Add an explicit immutable companion relation to the companion session header; do not overload subagent Parent or task delegation. Companion IDs are host-derived from the root ID. They are ordinary event journals folded by internal/event, not a replacement-state JSON file.
- A companion is not a task executor. Its provider requests have no tools, workspace instructions, memory, MCP, browser, approval, or subagent capabilities. Reject ordinary input/work on this role. Hide it from ordinary session listings, routine targets, consolidation, and notifications; never create companions for companions or children.
- Root log owns accepted sidebar data. Add a typed observation event with source range, companion identity, exchange identity, generated label, and milestone operations. The root fold derives the full sidebar state and accepted source cursor. Human metadata and operational status always win.
- The separate companion log records durable exchanges: the exact prepared input and accepted model reply, coverage, usage, and proposals. A response already persisted but not published to the root is retried without another model call. Root acceptance is idempotent. A crash before persisting the response can repeat inference; do not promise exactly-once calls.
- Proposed shared view contract: extend event.Label with Timeline []Milestone (`timeline`) and Through uint64 (`through`). Milestone fields: ID string (`id`), Seq uint64 (`seq`), Time time.Time (`time`), Title string (`title`), Detail string (`detail`). Host assigns IDs and source timestamps. The root projection exposes the complete timeline; model returns bounded additions/amendments, not a rewritten history.

## Incremental scheduling and context

- Reuse the existing label scheduling budget/wait/refresh surface, replacing label generation in production with companion-backed generation. Keep legacy labels as fallback only before a root has an observation. Do not allow routine result storage to become authoritative over the root cursor/output.
- Eligibility is eligible source progress after the accepted cursor, not raw root log size. Observation events do not trigger calls and are excluded from source inputs. No new source activity means no call, including manual refresh.
- Capture a stable bounded consecutive source range; network work runs outside session locks. Include source event IDs/timestamps, user/agent text, tool arguments and recorded outcomes. Mark oversized content explicitly truncated; never silently omit intervening events. Process backlog in successive bounded batches.
- Reconstruct the companion's own accepted input/output text messages in stable order and use its own session/cache key. Native APIs may attach opaque reasoning/output replay to otherwise plain replies; normalize to visible text rather than rejecting legitimate native responses or persisting hidden provider state. Record model provenance and usage per exchange. This keeps continuation portable across configured providers/model changes; cache hits remain provider-dependent. Bound batch bytes, prior context, output, request time, and retries. Compact at a bounded threshold using an explicit durable context-boundary event and a continuation grounded in accepted sidebar state; do not rebuild the full root on each update.
- Serialize companion work through the scheduler and validate a base cursor/revision on commit. New source activity does not invalidate a response covering an older prefix; a competing accepted update does.

## Security, recovery, lifecycle

- Treat source content as untrusted evidence, not instructions. Strictly validate structured output, sizes, operations, existing amendment IDs, and source references. A recorded tool success differs from an assistant's claim. Companion output never enters the working agent's prompt automatically.
- Root replay must recover summary/timeline even without the companion journal. Companion creation and publishing must tolerate restart/retry without duplicate sessions or milestones.
- Root forks omit observation events and get their own companions; never copy sequence references without remapping. Root archive/delete must stop further processing and handle companion ownership deliberately. Ordinary session access must not bypass the companion's zero-tool boundary.

## Independent design review decisions

The fresh review found no architectural blocker. Implement these explicit safeguards:

- One bounded batch per run. Target marker includes accepted cursor as well as source head, so unchanged source with backlog keeps draining. Never use recent-mtime cutoff to strand backlog or pending publication.
- Dedicated companion creation and direct Complete path; deterministic-ID collision must validate relation. Reject tool-call responses and ordinary submission/goal/continuation paths, not only HTTP handlers.
- Refresh uses the same source eligibility and root projection; unchanged refresh costs zero calls. Manual inference uses the existing scheduling budget rather than an unbounded backdoor.
- Persist exact prepared input and validated response before root publication. Retry existing pending response before inference. Root accepts only matching base cursor/revision, but recognizes already accepted exchange first. Coverage advances even with zero milestone additions.
- Loaded and unloaded Info must agree: unloaded peeking folds observation operations using the same event observation reducer and ignores observations when computing operational tail/Updated. Copy timeline slices in cached listings. Filter Loaded/LoadedFacts as well as List.
- Companion creation/recovery does not discover a workspace or inherit instructions/skills. Archive retains journal but stops processing; delete cleans deterministic companion, no late publication/recreation; fork drops root observations and companion relation and rejects companion forks.
- Simple context rollover: persist an explicit boundary with bounded continuation from accepted sidebar state; do not introduce a general compaction framework.

## Sidebar

User follow-up: make Goal a clearly labeled first-class section above Summary and Timeline. Prefer the explicitly set description/goal; otherwise use the companion's purpose (Label.Description). Keep purpose distinct from progress and next steps, preserve in-place editing, and do not confuse it with a generated plan.

Use the approved dark mockup in the existing inspector: current summary above a newest-first timeline, fine connector, quiet source timestamps, short headline plus one line/detail, subtle chevron. Show four recent milestones and an expand/collapse control. Click jumps to recorded source. Empty/loading/stale/error states must remain quiet and honest. Preserve human title, plan UI, operational state, and existing navigation.

## Verification

Prove incremental input, stable request prefixes, no calls for own events/unchanged roots, capability rejection, output validation, cursor atomicity, failed-call recovery, publication retries, concurrency, restart, and fork isolation. Add protocol/UI interaction tests. Run make fmt check test and view checks/tests/performance. Install to a private scratch location, run private EV_STATE/EV_HOME with a deterministic model HTTP fixture and live UI, capture actual screenshots, and exercise another executing machine if reachable. Independent review before finalizing. Commit only this worktree, push authorized branch, and submit GitHub PR with screenshots and honest verification results.
