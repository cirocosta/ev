# Palette search at 50,000 rows

On a ready catalog, the positions index helped single keys. For a newly built catalog followed by one short search, the extra work usually cost more than the search saved. The indexed candidate beat HEAD on 33 of 36 paired cycle medians for opening and typing `s`, `se`, `ses`. It beat matched OFF on 2 of 36. Once ready it beat OFF on 35 of 36 single-key medians and 27 of 36 prefix medians. These counts give each synthetic fixture equal weight. They do not estimate the mix of searches in practice.

HEAD is ev `df604b26857a6328f6aee5bf28cd5ef6f398a57a`. Runfast adds interior-hit bits, changes how the index is built, and updates greedy matching. OFF removes only the indexing machinery from runfast. Its optimized one-byte `match_indices` and multi-character `rest.find(wanted)` scorer are byte-identical to runfast's. All three use the same two boxed strings, score grouping and stable scatter. SHA-256 prefixes for `search.rs` are `848010b01935`, `2b4b4ec4aeec`, and `419b02c146df`, respectively.

## Fresh catalog and model adoption

Each cell gives median / p95 milliseconds. Each independent opening settles its empty results before the first key. The prefix sequence waits for adoption of each preceding result. Opening through adoption sums measured intervals per sample and excludes validation and digest work. It does not model input arriving before the initial build finishes.

| Catalog | Action | HEAD | Runfast | OFF |
|---|---|---:|---:|---:|
| Short | Open + miss | 20.084 / 24.519 | 16.868 / 20.572 | 8.876 / 11.929 |
| Short | Open + prefix | 24.150 / 29.330 | 20.581 / 25.177 | 11.711 / 16.328 |
| Overflow | Open + miss | 20.777 / 24.640 | 20.566 / 24.362 | 20.422 / 25.272 |
| Overflow | Open + prefix | 28.357 / 32.628 | 24.890 / 30.246 | 24.366 / 34.838 |
| Seed | Open + prefix | 29.711 / 36.129 | 26.213 / 29.892 | 16.137 / 18.906 |
| Paths | Open + prefix | 41.313 / 62.756 | 38.800 / 52.295 | 29.632 / 45.307 |
| Mixed titles | Open + prefix | 43.960 / 54.289 | 38.521 / 78.336 | 28.693 / 32.571 |
| Long paths | Open + prefix | 51.704 / 61.511 | 49.980 / 60.630 | 49.882 / 60.585 |

Runfast's worst mixed-title opening plus prefix was 99.398 ms, compared with 55.603 ms for HEAD and 36.329 ms for OFF. With 36 observations, p95 is the second-slowest and nearest-rank p99 equals the maximum. No tails were trimmed.

| Controlled stage | Short HEAD | Short runfast | Short OFF | Overflow HEAD | Overflow runfast | Overflow OFF |
|---|---:|---:|---:|---:|---:|---:|
| Worker build before typing | 19.437 / 22.843 | 16.387 / 20.340 | 7.012 / 11.026 | 18.138 / 21.212 | 18.172 / 21.839 | 17.177 / 23.927 |
| Caller open before typing | 19.947 / 23.519 | 16.858 / 20.938 | 7.672 / 11.764 | 18.734 / 22.012 | 18.735 / 22.425 | 18.091 / 25.781 |
| First miss `z` | 0.263 / 0.368 | 0.259 / 0.305 | 1.065 / 1.296 | 1.232 / 2.733 | 1.043 / 1.475 | 1.477 / 2.013 |
| First `s` | 0.443 / 0.593 | 0.430 / 0.536 | 0.699 / 0.886 | 1.181 / 1.506 | 1.129 / 1.530 | 1.178 / 1.876 |
| Then `se` | 2.081 / 2.814 | 1.798 / 2.088 | 1.794 / 2.075 | 4.299 / 5.301 | 2.714 / 3.304 | 2.790 / 3.681 |
| Then `ses` | 1.733 / 2.491 | 1.566 / 1.885 | 1.545 / 1.832 | 3.938 / 4.932 | 2.424 / 3.251 | 2.551 / 3.211 |
| Three waits | 4.247 / 5.891 | 3.804 / 4.454 | 4.042 / 4.791 | 9.475 / 11.719 | 6.257 / 7.953 | 6.589 / 8.285 |

All controlled names fit in the index. Short metadata always fits and overflow metadata never fits. The prefix visits 50,000 / 37,500 / 25,000 candidates and returns 37,500 / 25,000 / 12,500 title hits. In overflow, 12,500 rows need metadata scans on `s`, and all 50,000 need them on `z`. The large overflow improvement on `se` and `ses` is present with indexing disabled.

## Coverage and memory

The varied fixtures use `q` as a sparse first key and the same three-step prefix. Hit counts separate title matches from metadata matches, out of 50,000. Live bytes measure the requested heap delta between creating the palette and settling the initial listing. Each value repeated identically three times. Allocator overhead and physical memory were outside this probe.

| Catalog | First key and title / metadata hits | `s` title / metadata hits | HEAD live B | Runfast live B | OFF live B |
|---|---|---:|---:|---:|---:|
| Short | z 0 / 0 | 37,500 / 0 | 20,544,237 | 20,944,237 | 18,544,237 |
| Overflow | z 0 / 0 | 37,500 / 0 | 51,844,237 | 52,244,237 | 49,844,237 |
| Seed | q 0 / 2,472 | 50,000 / 0 | 24,023,820 | 24,423,820 | 22,023,820 |
| Paths | q 507 / 311 | 50,000 / 0 | 28,419,654 | 28,819,654 | 26,419,654 |
| Mixed titles | q 0 / 2,472 | 31,250 / 18,750 | 24,795,695 | 25,195,695 | 22,795,695 |
| Long paths | q 0 / 3,537 | 31,250 / 18,750 | 54,883,697 | 55,283,697 | 52,883,697 |

Runfast retains 8 extra bytes per row vs HEAD and 48 vs OFF. Build allocation counts are unchanged. In both controlled catalogs the worker makes 303,261 build calls, zero calls for the miss, and 54 calls requesting 2,136,580 bytes for the three-step prefix. The caller makes 26 calls requesting 2,221 bytes on open, 6 requesting 290 on the miss and 16 requesting 860 over the prefix. See [model.tsv](model.tsv) for all timings, tails, allocation counts, requested bytes and separately measured retired instructions. Worker build excludes subsequent empty-query ranking. Caller wait includes the worker time.

## Archived offscreen viewer

Median of six launches per arm, each with five rounds of 200 samples, all six launch orders. The keystroke case resets to empty before each of eight full queries on a ready catalog and samples through adoption. Refresh measures a single frame as summaries change with `session 1` active. Neither case measures a cold open or visible presentation cadence.

| Case | Arm | p50 / p95 / p99 ms | Max ms | Over 8.333 / 16.667 ms out of 6,000 | Strict pass | High load |
|---|---|---|---:|---:|---:|---:|
| Keystroke | HEAD | 1.327 / 2.735 / 3.932 | 27.054 | 128 / 15 | 2/6 | 4/6 |
| Keystroke | Runfast | 1.312 / 1.979 / 2.272 | 10.643 | 1 / 0 | 5/6 | 5/6 |
| Keystroke | OFF | 1.326 / 3.513 / 4.050 | 62.181 | 37 / 3 | 0/6 | 3/6 |
| Refresh | HEAD | 0.055 / 0.088 / 0.131 | 2.976 | 0 / 0 | 6/6 | 4/6 |
| Refresh | Runfast | 0.055 / 0.083 / 0.149 | 10.234 | 1 / 0 | 6/6 | 5/6 |
| Refresh | OFF | 0.071 / 0.110 / 0.178 | 6.171 | 0 / 0 | 6/6 | 3/6 |

Runfast won all six paired keystroke p95s against each comparator but missed the 2 ms limit once at 2.045 ms. Refresh p99 increased against HEAD. Median allocations were 547 calls / 55,943 bytes for keystrokes and 9 / 274 for refresh across all arms. Timing noise and frequent high-load flags limit precision.

## Verification

All dates below are 2026-12-12 UTC. Apple M6, aarch64 macOS, Rust 1.99.1, pinned ev-ui `103e204ef4479bc197c03302c5ed0a6834b9c069`. The viewer archive's binary and source hashes, all 448 Cargo target profiles and features, and saved results were reverified. Viewer timing ran 23:11:27 to 23:23:06. The older prefix replay ran 23:27:17 to 23:27:36 and agreed on 120 result digests. Its legacy OFF kept an older greedy matcher, so those times are excluded above.

The standalone model used release dependencies, opt-level 3, one codegen unit, no debuginfo and the probe feature. Matched OFF was built at 23:27:04 to 23:27:09. The controlled series ran 23:27:38 to 23:27:50, with load 7.22 to 7.41. The varied fixture builds ran 23:28:01 to 23:28:20 and timing ran 23:28:20 to 23:28:58, with load 9.73 to 11.87. Each series ran one process at a time, all six arm orders, six repetitions per process, alternating miss or sparse and typing order. Checks matched visits, hit counts and result order digests through `filter` and `settle` across 108 timing processes. Counts and instructions used separate processes with one and two repetitions, respectively. Retained bytes came from separate untimed builds. Only viewer results include frame work.

## Why the table was removed

This historical A/B isolates the row index. It predates the borrowed searchers. The seeded data uses synthetic sessions. The path fixtures use repository filenames and synthetic metadata. No private session directory was read. The paired Runfast and OFF builds keep the same scorer. The path catalog retained 2,400,000 bytes more with that index. Median open plus three prefix edits rose from 29.632 to 38.800 ms.

A separate compact representation with a 127-byte cutoff is labeled `clean` in [coverage](shares.tsv) and [storage](storage.tsv). Its comparison without the index is `lean`. The more compact format indexed both fields on 14,473 of the 50,000 path rows. It still covered all 50,000 titles but only answered 14,845 of the first `q` queries without fallback. It added 2,000,000 live requested bytes over lean. Each comparison uses its own matched control.
