# EV #2144 item 2: preserve unsent Details editor at Quit

Scope: https://github.com/cirocosta/ev/issues/2144#issuecomment-8083055751
Exact base ec93c021a82064f10998b30ec0ac86dad81fb5ae; final staged tree 2f19dde21e7cb2453480c5c3d840bec6d642ddac; patch SHA256 994baafcc9fa1645f226df76ea975b9bfb1adbf9c889c9fae63431bc2fb1fbad.

No changes to Home, PR comments, persistence, confirmed deletion, save routing, or the ordinary frame declaration. Only one extra quit-time lookup of retained Details drafts and an existing session/details reopen; focus and folded Goal section are restored. Block when editor is dirty, saving, or has active uncommitted composition. The actual field is editable or can be explicitly cancelled with Escape. A clean editor does not block quitting.

## Actual scripted correctness

XPS task-owned detached checkout (no real session). With exact final test source and production guard absent, `cargo test --locked -p ev-desk --test desk details::quit_details -- --nocapture` exits 101, 10/10 dirty test cases fail at actual mock host Quit called despite retained draft, clean control passes. Restore final staged two product files and assert same tree, run `cargo test --locked -p ev-desk --test desk details:: -- --nocapture` and `cargo clippy --locked -p ev-desk --test desk -- -D warnings`.

Coverage: all four field editor variants with exact focused text, folded Goal/description, hidden Details, owner tab closed, owner omitted or archived from the published complete listing (fake fixture still serves history), actual replacement goal, actual Lost/no transcript owner and Escape→successful Quit while disconnected, replacement follow route plus lineage (new same-session source witnessed), held save → explicit refusal → Escape. In available-route tests common fixture's direct marker confirms no preceding save; disconnected test confirms no pending request and no source send while owner remains lost. Every refused Quit asserts the actual owner key and real editor focus. No live credentials/provider connections.

## Release non-regression measurement

Mac task-owned exact 6ed7708dfe62cc0ebd1e99dfdd09793b73b66e70 base and candidate's identical production patch; intervening ec93 changes only session/context.rs and irrelevant to this offscreen Details fixture. The bench-fixture.patch applies only to a local measurement checkout, not proposed source. Existing no-allocation Details test both pass. Six AB/BA pairs, same 100k warmed NullPresenter Details frames in each process, no build or other timing concurrently on Mac. All 12 measured runs 0 allocations and 0 requested bytes.

Base times (ms): 584.256, 574.107, 575.373, 570.493, 572.771, 575.008.
Candidate: 578.430, 578.294, 582.292, 583.444, 584.011, 583.500.
Median 574.557 →582.868ms (+1.45%, ~83ns/frame). Modest consistent wall drift, not a performance improvement claim. Unchanged frame function's symbol size 0x2904 bytes; identical 2625 mnemonic lines; 2383 opcode encodings identical; remaining difference only branch relocations (137 bl), addresses (53 adrp,49 add,3 ldr). This establishes no extra hot-path instructions in this function; layout and attribution differences remain possible.

Three actual EV Profiler time-profile pairs (binary SHA256 9a2fc2f40cf9cd22422573d4bcb667789e7636ea3ec51b199a396682f617d686):
`ev-profiler record DIR -- <binary> dot_quit_details_warm_profile --ignored --exact --nocapture`, `ev-profiler top DIR --sort total --limit 0`, `ev-profiler summary DIR`.
Total recorded lengths: base 584/585/590ms, candidate 595/602/597ms. Details::show inclusive samples 135/131/153ms versus 137/145/141ms (aggregate 419→423ms), roughly 24% in both. Statistical time weights, not directly measured duration of a function. Raw trace bundles retained locally outside evidence. No native presentation, physical FPS or compositor latency claim.

Release binary SHA256s:
base 751e996d5b0a22967bbc35b64cb83a6f3e246638b73d7946c4c16e1ff8f1d281
candidate b9b853fb08740f3ba685b80c207818837ca7d1b337e12aeeed6622f4bd0ce996

Final exact gate results: XPS guard-absent mutation 10 failed exactly at host Quit assertion / one clean control passed. Restored final tree; 61/61 Details passed on XPS and Mac. XPS strict Clippy passed. Final test-only delta from V2 had two assert_eq diagnostic improvements; no production change. All six actual samples.xml exports contain only the respective task-owned test process and threads (one PID per capture); binary paths are task scratch or system libraries. No unrelated processes or secret-pattern matches found. Included gzip copies preserve exact original exported XML bytes; XML-SHA256SUMS.txt lists original decompressed hashes. SHA256SUMS.txt checks every evidence file, excluding itself.
