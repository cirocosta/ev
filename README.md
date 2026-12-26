# Independent EV #2332 review

Review head 1b1f8c8705b14b0395c120862583a990dda3a5e4, original merge base ead3c32b6a08e1f524abd49edbe30e36519a7fd5. Current main at final inspection 6af095c8124336cc6d65d2e795e32579d95c359e, still conflicts statusbar/feed paint. No PR branch or production checkout changed.

## Focused transcript behavior

On Mac, apply focus-regression.patch (test-only) to exact head. cargo test --locked --release -p ev-desk --test desk dot_escape_in_focused_search_with_request_editor_open -- --nocapture. Real scripted Rig failed exit 101: focus search after opening request editor, Escape leaves WC -L rather than clearing. SHA256 red binary ad43b2f2b8b6c87f363dc1e01f42d40fc9cc38d824d5256b7d21d18c3ec2e0fc. Apply focus-fix.patch, a scratch split of focused search Escape from list policy, then cargo test --locked --release -p ev-desk --test desk transcript:: -- --nocapture. 37/37 pass (including new regression). Candidate binary 5e2bbd8e38492c4ec27722f9f1c0b23d856230ae613d08a60e525a0ecef2473f. No native presentation or OS accessibility acceptance.

## Shell call key update microbenchmark

Mac ARM64, Rust 1.99.1, FxHashMap/rustc-hash 2.1.3 from locked build. Standalone key-probe.rs duplicates the exact old/new map update operations (same Arc<str>, Option<i64> and borrowed ID); intentionally excludes turn walk/time conversion and the rest of TimelineLog. 256 synthetic 37-byte IDs, 10000 rounds, AB/BA repeated 6 pairs per workload, all answers matched. Cold recreates the map on each round (not an end-to-end replay); warm preloads and repeatedly updates every ID, allocation counter tracks alloc/realloc requested bytes and may amplify old overhead.

| Median ns/update | Old | New |
|---|---:|---:|
| Cold | 29.671 | 32.962 |
| Warm | 19.561 | 4.821 |

Cold: identical 2,640,000 allocator calls and 480,600,000 cumulative requested bytes per run. Warm: 2,560,000 calls/143,360,000 bytes → 0/0. Cold +11% isolated operation (extra lookup on miss), warm -75% with instrumentation. Neither number is a full timeline/Desk latency claim; the warm tradeoff is worthwhile if actual watched workload rewalks existing calls. Exact key-probe binary SHA256 40e7ca965619ef1a1f4848a3dbfcc977d206db7b60e2881cf8168f8d822a989d.

Actual EV Profiler Time Profiler captures 128M identical warm ops each; binary SHA256 33047e1eebd03c106ee6c52a9b12f535a1c539ec4bb3c117fa311f9ec7507183. ev-profiler record DIR -- key-probe old warm 500000 (repeat new); summary; top --sort total --limit 30. 2422→620 samples; old 1170ms inclusive Arc::from_slice, absent in new. Only own scratch benchmark process each, PIDs 64269/64280. Raw OS recording bundles excluded.

## Diff range oracle

Standalone source-extracted actual old raw_offset and new raw_range/changed_words/whole_words bodies (diff-oracle.rs), same memchr crate from locked build. 7381 texts with lengths 0–4 across ASCII, tab, space, accented and CJK, combining mark and emoji. Compare all 176737 expanded char-boundary range pairs against old exact mapper; all equal. For all 672400 pairs of texts length ≤3, 112595 nonempty Option results from changed_words, every whole-word range is valid as a UTF-8 slice on its own side. This is finite source-extracted evidence, not a replacement for actual Desk regression tests or visual parity.
