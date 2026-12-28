# Find a delay

## Watch a live turn

Run `ev top` in a second terminal while a turn is active. It can
start a missing local server. Use [`ev status`](server.md) first
if you only want to check for a listener.

```sh
ev top --once
ev top --interval 0.5
```

`--once` prints the change between two readings and exits.
Redirecting stdout also selects one sample. In a terminal, press
`q` or Ctrl-C to quit. The default interval is one second. Set
`--interval` from 0.01 to 3600 seconds. The wait varies by up to
a quarter of that value. The header shows actual elapsed time.

Two rows from separate runs, with the server lines omitted,
show where to look next.

```text
SESSION          MODEL   TOOLS  PERSON JOURNAL    LOCK    REST  WORST SYNC
e3ea605a619c    100.0%    0.0%    0.0%    0.0%    0.0%    0.0%  112us
8d44375a8bfd      0.0%    0.0%  100.0%    0.0%    0.0%    0.0%  45us
```

The first turn ran inside Claude Code. A full `MODEL` column is
normal here. The hosted runtime's tool calls count under `MODEL` too.
The second waited for two answers to an `ask` call.
After the answers arrived and the turn ended, the row disappeared
on the next idle sample.

Use `ev resume --observe ID` to inspect the session. To
[take control](sessions.md#continue-from-the-terminal) and answer,
use `ev resume ID`. For a project session, the first column works
if the prefix is unique. For a [named assistant](assistants.md#find-a-named-assistant),
look up the full chapter ID with `ev assistants --json`.

Each row divides one session's measured turn time into shares.
These are wall times. A session can spend the entire sample waiting
and use little CPU. The busiest sessions come first. `all sessions`
adds their times before computing the shares.

| Column | What the turn is doing |
| --- | --- |
| `MODEL` | Calling a provider, including retries and compaction, or running a hosted turn |
| `TOOLS` | Running an ev tool, including waiting on a worker |
| `PERSON` | Waiting for an answer, possibly from another session |
| `JOURNAL` | Writing and syncing records |
| `LOCK` | Waiting for a contended session lock |
| `REST` | Other work, including a shell command run by the user |

`WORST SYNC` is the longest sync since the server loaded that
session. A dash means it has yet to record one. For the current
interval, check `journal_sync` and `lock_wait` above the table.
The p50 and p99 values give histogram bounds. Up to three slow
routes appear if the p99 bucket starts at about 67 ms or higher.
`fanout` counts dropped transient frames, removed subscribers and
reattachments.

The [timing endpoint](http-api.md#inspect-server-timings) stops
the request timer when a response is ready. To investigate a
slow redraw, measure the client too.

## Reproduce one operation

Run these commands at the repository root. Each test generates
its own data. None needs a model, a running server or your history.

| Symptom | Case | Timed operation |
| --- | --- | --- |
| First attach after the server died during a turn | [Recovery](#recover-an-interrupted-turn) | Attach at the end of the journal |
| Find is open while an answer grows | [Desk](#search-a-changing-answer) | Update existing matches |
| A long conversation slows down on a phone | [iOS](#update-a-conversation-on-ios) | Group and publish feed rows |

## Recover an interrupted turn

```sh
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
cargo test --locked --release -p ev-session --features perf --lib -- \
    --ignored --nocapture --test-threads=1 bench_server_recovery_attach
```

The [test](../crates/ev-session/src/session_perf.rs) writes a journal
without its final `turn.end`. It opens a fresh manager, times
`manager.attach`, checks that recovery added a record and shuts down.
Only the attach is timed. The viewer already has every durable record.

Read `median` and `p90` on the `attach.recover` line. `per-event` divides
one attach by the number of records. Each size gets two warm-ups and
12 samples. The file was just written, so expect warm reads. Set
`EV_PERF_DIR` to a directory on the target filesystem to include its
sync costs. The default is the system temporary directory.

For a machine-readable result, save the output in `run.log` and run

```sh
sed -n 's/^EV_BENCH //p' run.log |
    jq -r '[.case, .ns_median / 1000000, .alloc_bytes_per_event] | @tsv'
```

The columns are the case, median milliseconds and bytes allocated per
record. An extra pass over the journal can show up in all three of
elapsed time, allocation count and allocated bytes.

## Search a changing answer

```sh
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
cargo run --locked --release -p ev-desk --features perf --bin ev-view -- \
    perf desk.search_tail_50k --rounds=3
```

The [fixture](../crates/ev-desk/src/perf.rs) has 50,000 rows. A search
for `needle` finds 500 matches before the last row. Each sample flips
that row between `A needle` and `A need`. The test checks the match
count after every update.

Start with `rows_per_scan`. The feed includes one neighbor in the
changed range. The worker can keep matches in the first 49,998 rows
and read two. A new query still needs a full search. The timer excludes
the initial search, row construction, highlighting and painting.

Read `p50` and `p95` from the best round (300 samples). `p99` and `max`
use all 900 samples. This case reports changes without enforcing a
budget. Replace `desk.search_tail_50k --rounds=3` with `--list` to find
layout and rendering cases.

## Update a conversation on iOS

Run the [Release diagnostic](ios.md#measure-feed-updates). Compare
`publish kept` across builds on the same simulator. It applies 44
records to each history. The full rebuild (`anew`) always runs first.
A late tool result may force a rebuild from an earlier user message.

Look at individual runs. A drop in the median can hide a slow update.
For a visible stall, measure presentation on the affected device.

## Read a comparison

Build the baseline twice or repeat it unchanged. If the two runs
disagree by as much as the proposed improvement, investigate the
variance first. Then alternate baseline (A) and candidate (B), for
example `A B B A A B B A`. Keep the inputs, build flags, filesystem
and machine fixed.

Here is one set of Release runs on an Apple M4 Pro with macOS 26.7,
Rust 1.99.1 and Xcode 27.3. Each range spans four run medians. The
control column gives two earlier runs of A, excluded from the ranges.
Times are per operation.

| Workload and revisions (A to B) | Control | A | B |
| --- | --- | --- | --- |
| Recover 10,001 records, `7f18ac75c` to `5da6ccb36` | 169.70, 169.68 ms | 169.56-169.93 ms | 113.08-113.65 ms |
| Update Find, `c5f42b872` to `914a777ab` | 1.05, 1.05 ms | 1.04-1.06 ms | 6.25-6.38 us |
| Publish on 20,000 records, `13838b5a3` to `a487da45d` | 2.51, 2.33 ms | 1.93-2.00 ms | 0.54-0.69 ms |

Recovery skipped one journal pass. Allocated bytes per record fell
from 21,274 to 14,246. Find read two rows instead of 50,000. Only
CLI help changed between the Find baseline and the search fix.

The iOS build reused the unchanged prefix on an iPhone 18 Pro
simulator with iOS 27.2. Both builds excluded the same test file
that depended on Debug-only counters. The two early control runs
were slower than every paired baseline. Compare within the paired
runs. Even there, the slowest sample rose from 5.39 to 6.16 ms.

See [performance checks](../CONTRIBUTING.md#measure-performance-before-calling-it-faster)
for CPU sampling and display measurements. Use `make server-perf` and
`make desk-perf` to check adjacent cases. These targets use Cargo's
default Release settings unless you supply the same overrides.

[Architecture](architecture.md) | [Documentation](README.md)
