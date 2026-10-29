# Staged codemode reads and future dependency proposals

The selected slice implements explicit `defer` and `resolve` for bounded local
reads. `ref` and `agent` remain proposals. Historical paid screens tested prompt
variants and direct Jev judgments; they did not test this executor. The budgets
of 30 DeepSeek sessions and 24 Jev requests are exhausted. No live evaluation,
automatic effect, child-agent work or new paid request is authorized here.

## Staged read composition

`(defer "tool" arguments)` creates one inert run-local recipe. Its arguments are
ordinary eagerly evaluated concrete JSON. Construction does not admit or execute
a tool. Only the canonical local `read_file`, `glob_files` and `grep_files`
builtins are eligible. A Runner backend is rejected explicitly; resolution never
bypasses it to read a potentially stale local workspace copy.

`(resolve value)` demands recipes reachable through the supplied containers and
returns the same shape with each recipe replaced by its `{text, data}` reply.
Ordinary eager code supplies the barrier between dependent stages. For example:

```lisp
(let listing (resolve (defer "glob_files" {"pattern": "*.md"}))
     paths (get listing "data" "matches")
     reads (map path paths (defer "read_file" {"path": path}))
     replies (resolve reads)
     (map reply replies (get reply "data" "content")))
```

The first resolve produces concrete paths. `map` constructs recipes without
starting reads. The second resolve admits independent ready reads within limits.
Completion order does not change list order or object shape. Empty input works.
Reads can observe changing files; this is not a filesystem snapshot.

Each construction creates a distinct identity even for equal arguments. Reusing
one recipe executes it at most once in a program, including across resolve
stages. There is no content deduplication, cross-run cache or automatic retry.
Undemanded recipes start nothing. Recipes cannot appear inside another recipe's
arguments, so same-resolve dependencies and cycles cannot be expressed.

Containers and mapping can carry recipes. Operations that require concrete
contents reject unresolved recipes instead of waiting implicitly. Returning an
unresolved recipe is an error. Existing eager `call` keeps its serial behavior
and permissions; it does not overlap a resolve that has not drained.

## Bounds and admission

The selected bounds are:

| Resource | Bound |
| --- | --- |
| Constructed recipes per program | 32 |
| Unique demanded recipes per resolve | 32 |
| Combined eager and unique deferred executions | 32 |
| Active deferred reads per program | 4 |
| Shared active deferred reads per server Config | 16 |
| Shared outstanding queued plus active reservations | 64 |
| Encoded concrete arguments per recipe | 64 KiB |
| Structured reply | Existing 2 MiB cap |
| Aggregate retained replies returned by a host | At most 8 MiB and remaining VM byte room |
| Requested search hits | Default/zero 200; reject requests above 1,000 |

The existing 64 KiB source/output, depth 128, 1M steps, 100K values and 8 MiB
logical data budgets remain. Traversal, rebuilding and cached output consume
these budgets. Host capture counts complete encoded text and tagged structured
data, including envelope fields and escaping, with a capped counting writer.
It does not count only file-content bytes or build an unbounded temporary JSON
string. These limits apply to deferred reads; they do not bound all server I/O,
OS threads, heap use or wall-clock cleanup time.

Preparation validates decoded argument types, unknown fields, regex/glob syntax,
search limits and backend eligibility before admission. Execution can still fail
on the filesystem. Prepared search collection is sequential, retains at most
1,000 hits and 2 MiB of encoded native result data, and uses the existing grep
source-file cap of 4 MiB. Prepared read_file keeps its existing 16 MiB source-file
cap and checks complete native encoding before structured bounding. Eager search
behavior is unchanged.

## Ownership and durable outcomes

A turn-thread coordinator owns admission, journal transitions and publication.
Prepared workers mutate neither session nor journal. No worker holds a session
mutex while waiting for capacity or filesystem work. Outstanding capacity is
reserved before execution; active permits remain owned until the worker is joined.
No detached worker or unowned cancellation watcher is part of this slice.

Admission is durable before execution starts. Results are durable before the VM
receives replies. A failure stops further admissions after observation, requests
resolve-local cancellation and drains every started sibling. It does not cancel
the whole turn merely because one read failed. The resolve returns no partial
aggregate. Among observed failed calls, the lowest construction ordinal selects
the reported failure. Timing and cancellation can change the observed failure set.
Every observed outcome remains recorded; unadmitted work is not called executed.

Thread creation failure after admission records known not-started failure. Worker
panics trigger cancellation and draining. An owner unwind signals cancellation
before joining owned jobs. Aggregate capture overflow records actual child
outcomes honestly: a successful read does not become a fabricated tool failure
merely because its result cannot fit the resolve aggregate.

Steering and turn cancellation stop admissions and drain owned work. Filesystem
calls and journal appends can delay observation and cleanup; there is no hard
wall-clock drain guarantee. Cancellation never establishes rollback. Journal
append failure stops admission, cancels/drains and remains an explicit fatal
error. Undurable observations are not published as durable results.

## Authority, recovery and observation

Deferred concurrent admission requires allowlisted read metadata, one parent and
one stage. Every already-open call must satisfy the same constraints. Unmarked
legacy eager calls still require a single open nested call. A recipe ordinal is
unique under its parent even after closure. Authority has a defensive hard bound
of 32 open nested identities; the runtime starts at most four per program.
Every open child blocks parent completion and turn end.
Legacy journals remain readable. Older servers that enforce single-open admission
cannot replay journals containing the new overlapping reads; downgrade requires
a version that understands this event contract.

End-turn, restart and fork reconcile open identities in admission order before
closing the outer program. Recovery records interruption or outcome-unknown;
it does not replay tools or resume the VM. Fork reconciliation does not cancel
or join work owned by its source session. Failed journal closure remains an
explicit recovery error.

Admission records bounded recipe/stage identity and actual demand origin.
Completed results can record worker-observed start, finish, queue duration and
finish-to-owned-join cleanup delay. Durations use monotonic time; wall clocks can
move. Known not-started and outcome-unknown recovery records have no invented
execution start. Stages express actual control barriers, not fine-grained data
edges. No live-start event, graph UI or speedup is promised.

## Future ref and agent proposals

A future `(ref recipe "data" ...)` could carry an explicit path dependency into
another recipe's arguments. It would require argument resolution and dependency
scheduling within one resolve. It is unsupported in this staged slice. The
current alternative resolves one phase and constructs the next from concrete
results, as in the glob example above. Compare equivalent deterministic tasks
before expanding the language.

A future `(agent arguments)` would construct a root-owned child recipe resolving
to a terminal result, rather than today's native subagent tool's starting handle.
It needs its own admission, authorization, model/cost budget, durable linkage,
completion/error/timeout distinctions, stop/drain and restart reconciliation.
It is unsupported. Existing direct-only/root-only restrictions remain intact.

Existing typed `decide`, `verify_claim` and `rank_evidence` tools can compose
with ordinary Lisp `if`. They are not on the deferred-read allowlist. Only
explicitly selected evidence may reach a configured external service, and a
judgment never supplies authorization. Confidence thresholds are illustrative
until calibrated; invalid, unavailable or unknown evidence must fail or abstain.
The [mock gate fixture](jev/README.md#existing-lisp-composition) tests eager
composition without a real Jev request or downstream action.

## Verification boundaries

Use deterministic local barriers for overlap and limits, reversed completions
for identity/order, and failure/cancellation/append fixtures for owned draining.
Exercise restart, end-turn and fork reconciliation, plus legacy serial programs,
direct-only restrictions, permissions, attachment limits and retained effects.
Local tests establish those specific execution facts; generated expression width
and historical model success do not establish overlap or throughput.

The [Bass notes](bass.md) describe source inspiration, not a runtime dependency.
The [historical codemode results](codemode/results-2026-10-28.md) and
[Jev results](jev/results-2026-10-28.md) retain unsuccessful variants and study
limits. Raw journals, private reasoning, requests/responses, credentials and
binaries stay in ignored scratch and are not part of this archive.
