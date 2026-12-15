# HTTP timing metrics

`GET /v1/server/timing` reports the metrics below, since the server started. A
histogram is an object: `counts` holds one count per bucket, `upper_ns` the
exclusive upper edge of every bucket but the last, `count` their sum, and
`sum_ns` the sum of the durations. Its 24 buckets double from 1 us; the last
starts at 2^32 ns (about 4.3 s). The regime totals (`*_ns` counters) sit under
`turn`, and the subscriber counts under `fanout`. Both appear for the whole
server and in each row of `sessions`, which lists loaded sessions by `id`. A
session row counts the regime its turn thread is in up to the reading, so a long
model call or tool shows as it runs; the server-wide `turn` counts a regime when
it ends. Each session row also holds `worst_sync_ns` and lists its `subscribers`
by `id`, with a `passive` flag and their own `fanout`, where `removed` is 1 once
the session removed it. Clients ignore fields they do not know, and a missing
field reads as empty: a server that predates `worst_sync_ns` leaves it out.

`requests` is a list of `{"route", "time"}` objects, each `time` a histogram:
one per route that has served a request, in route table order, named by method
and the router's pattern, such as `GET /v1/sessions/{}`, never by the raw path.
The last, `other`, holds requests no route matched: an unknown path, a wrong
method, or a caller refused before routing. Each time starts when the server has
read the request head, before it reads the body, and ends when the handler's
response is ready. It measures the server's processing, so it leaves out what
measures the client and the network more: compression on the network listeners,
whether done before the head or as the body is sent, and any socket write or
backpressure. A stream, such as an event follow, counts once, when its handler
returns it. A request whose caller leaves before then is not counted.

| Metric | Kind | Unit | Meaning |
| --- | --- | --- | --- |
| `journal_sync` | histogram | ns | The duration of each journal sync. |
| `worst_sync_ns` | maximum | ns | A session's longest sync of its written records since it loaded. |
| `lock_wait` | histogram | ns | Time a thread blocked on a contended lock taken through the session crate's `lock` helper, including each session's own. |
| `requests` | histogram | ns | Time to answer each HTTP request, as a histogram per route: the server's processing time, from reading the request head to the handler's response being ready, before compression and any socket write. |
| `other_ns` | counter | ns | Turn-thread time outside the other regimes. |
| `model_ns` | counter | ns | Turn-thread time in provider calls (model turns, compaction, diagram repair) and the hosted Claude Code runtime's run. |
| `tools_ns` | counter | ns | Turn-thread time in tool calls, including a subagent wait inside one. |
| `human_ns` | counter | ns | Turn-thread time waiting for a person's approval or answer. |
| `journal_ns` | counter | ns | Turn-thread time writing and syncing journal records. |
| `lock_ns` | counter | ns | Turn-thread time blocked on a contended lock in the session code. |
| `dropped` | counter | count | Transient frames a full subscriber queue could not take. |
| `removed` | counter | count | Subscribers removed because their full queue could not take a record, a `live` frame, or a passive subscriber's text delta. |
| `reattached` | counter | count | Event streams that attached again to a loaded session after their subscription ended, within the same response. |
