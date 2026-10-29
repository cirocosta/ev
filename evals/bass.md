# Bass: ideas for observable concurrency

Source inspection at
[`vito/bass@6b23e590a23b81d21453a7cf80f0770490950b6d`](https://github.com/vito/bass/tree/6b23e590a23b81d21453a7cf80f0770490950b6d).
The original investigation retained a reference clone in ignored scratch.
This source port does not include it. No Bass builds or runtime experiments
were performed. This is inspiration, not a dependency plan.

## Separate a recipe from execution

Bass represents commands as serializable thunks containing their inputs. Creating
a thunk does not run it; `run` or `read` demands its result. A thunk output path
passed to another thunk expresses a dependency. See the
[README](https://github.com/vito/bass/blob/6b23e590a23b81d21453a7cf80f0770490950b6d/README.md#L16-L80).

That distinction is more useful to ev than copying Bass syntax: a tool recipe
could give ev node identity, arguments and dependencies before any effects. A
solver can schedule independent branches without the model emitting shell job
control. Bass's normal Lisp argument evaluation is not generally parallel;
laziness applies to its command recipes.

## Scheduling belongs below the language

Bass translates thunk dependencies into BuildKit LLB, delegating solving to
BuildKit. Its conversion of a referenced thunk path recursively establishes an
input state. See the
[architecture](https://github.com/vito/bass/blob/6b23e590a23b81d21453a7cf80f0770490950b6d/README.md#L167-L194)
and [conversion](https://github.com/vito/bass/blob/6b23e590a23b81d21453a7cf80f0770490950b6d/pkg/runtimes/buildkit.go#L1687-L1714).

Ev needs its own admission, authority, recovery and budget semantics. The eager
synchronous `Host::call` path stays serial. Staged resolution needs its own
owned admission and collection path; graph syntax alone does not supply one.
BuildKit's build assumptions do not cover arbitrary mutable ev tools.

## Record the graph as events

Bass converts solver progress into vertices with IDs, input IDs, names, cache
status, start/completion times, cancellation and errors. Tasks and logs attach to
vertices. See the
[progress conversion](https://github.com/vito/bass/blob/6b23e590a23b81d21453a7cf80f0770490950b6d/pkg/runtimes/buildkit.go#L2094-L2156).

For ev, this suggests durable node/edge identities plus observed lifecycle and
output attachments. The UI could render a timeline or DAG from facts, rather
than guessing structure from prose. Bass notes lost grouping during conversion;
its [HTTP guide](https://github.com/vito/bass/blob/6b23e590a23b81d21453a7cf80f0770490950b6d/docs/lit/guide.md#L394-L398)
also says progress is server-side rather than exposed through that HTTP path.
Observability must survive transport, not only work in one local renderer.

## Own cancellation and draining

Bass's [Runs](https://github.com/vito/bass/blob/6b23e590a23b81d21453a7cf80f0770490950b6d/pkg/bass/runs.go#L10-L48)
tracks work, stop functions and errors, with `StopAndWait`. This supports an ev
rule: a graph owns its admitted operations and waits for their cleanup. Stopping
new admissions is distinct from canceling already-started work, and neither
proves rollback of external effects.

## Do not copy caching blindly

Bass documents success-only thunk caching but explicitly does not enforce
hermeticity. Ev reads may change, and tools can write files or mutate external
systems. A serializable recipe is not proof of purity, deduplication safety or
permission. Cache policy needs an explicit supported domain and invalidation.

The [staged read slice and future proposals](concurrency-design.md) starts with bounded
independent reads, not general effects. The next syntax eval should compare
recipe/dependency representations only after the execution contract is defined.
