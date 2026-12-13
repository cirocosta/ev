# Palette input through result adoption at a4a4be866

For `session 1`, the current input path requested 3 allocations totaling 137 bytes. Main requested 6 totaling 186 bytes. The revision with owned searchers requested 6 totaling 329 bytes. The current view reuses its text buffer and dispatches a normalized query. The worker builds borrowed searchers on demand.

## Input and worker costs

Each entry gives allocation calls / requested bytes on the caller with the preceding worker parked. The field already holds the changed text. Main and owned copy it and call `filter`. Head calls `edit_field` and `apply_input(Some(&snapshot), true)` with an unchanged directory. Buffers have enough capacity for each edit.

| Input | Main 1f4a058e5 | Owned cfaafbbbd | Head a4a4be866 |
| --- | ---: | ---: | ---: |
| `s` | 5 / 163 | 4 / 162 | 3 / 129 |
| `se` | 5 / 166 | 6 / 310 | 3 / 130 |
| `session 1` | 6 / 186 | 6 / 329 | 3 / 137 |
| `se ss si on` | 8 / 190 | 12 / 766 | 3 / 139 |
| Single 64 KiB word | 5 / 196,768 | 4 / 131,232 | 3 / 65,664 |
| 64 KiB of two-byte terms | 21,862 / 1,747,592 | 25 / 1,704,488 | 16 / 1,114,112 |

For `session 1` on seed, batched pending replacements took about 3,466 / 3,981 / 2,324 net caller instructions in column order. Worker compute took 139.48M / 31.27M / 30.00M instructions. Head requested 32 worker allocations totaling 1,261,936 bytes, versus 30 totaling 1,282,696 with owned searchers. Polling a ready result took 1,614 / 0.167 / 0.188 microseconds at the median. Main can scan results for the old selection on a fresh query. Warm highlight ranges at head required zero allocations.

## Adoption time

Values are median / p95 milliseconds for a free worker, from model edit through `settle()`. Each 50,000-row case has 24 samples across six rotated launches per revision. The 1,024-row guard has 12. Prefix totals sum three timed edits per repetition. Each edit adopts its result before the next. Reset also adopts an empty query between edits outside the timer. All three prefixes matched all rows on both catalogs.

| Catalog and query | Main | Owned | Head |
| --- | ---: | ---: | ---: |
| Seed `session 1` | 7.495 / 7.644 | 1.694 / 1.709 | 1.541 / 1.576 |
| Seed `s → se → ses` live | 6.673 / 6.875 | 1.790 / 1.857 | 1.488 / 1.548 |
| Seed with reset | 9.202 / 9.362 | 1.793 / 1.944 | 1.476 / 1.565 |
| Long `s → se → ses` live | 37.643 / 39.447 | 8.219 / 8.427 | 7.954 / 8.263 |
| Long with reset | 32.791 / 33.331 | 8.193 / 8.867 | 8.097 / 8.714 |
| Long 64-byte path | 29.892 / 30.157 | 2.491 / 2.566 | 1.892 / 2.208 |
| Long 65-byte path | 30.405 / 30.709 | 19.368 / 19.648 | 1.887 / 2.301 |
| Seed `se ss si on` | 9.461 / 10.111 | 6.112 / 6.823 | 6.515 / 7.008 |
| Long 1,024 rows, single 64 KiB miss | 287.578 / 313.133 | 180.510 / 185.564 | 0.051 / 0.058 |

Head was slower than owned on the four-term seed query. The large single-word improvement came from worker rejection of impossible lengths. Its caller median alone was 44.6 microseconds at head versus 41.1 with owned searchers.

All 540 supersessions rejected stale publication and adopted the fresh order. When `s` was superseded by `se` after dequeue, head exited before the first row with zero allocations. Main and owned reached row 2,048. All 27 standalone cases and 12 prefix steps agreed on result and highlight digests. Model tests passed for main, owned and head (28 / 47 / 52).

The main timing pass ran 01:34:00–01:34:41 UTC on 2026-12-13 with one-minute host load 3.16–3.59 at launch. Rendering, application pre-poll, live input and catalog building are outside these model measurements. The small samples and shared host limit tail estimates. See [complete replay bundle](ev-2020-a4a4be866.zip?raw=true), [stages](data/stages.tsv), [prefixes](data/prefix.tsv) and [cancellation](data/cancel.tsv).

The archive contains the measurement scripts, source comparisons, tables, tests and replay instructions. SHA-256 is `f930777f8a393f201bf106260c61f15eedee52713def52aaca2b779df553bade`. These numbers describe a4a4be866 before the separate Desk ordering changes.
