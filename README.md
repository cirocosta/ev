# EV #2144 item 2: local recovery for unfinished PR work at Quit

Scope: https://github.com/cirocosta/ev/issues/2144#issuecomment-8083425788
Fresh base 1a92d16713c9f3bfa917d8b792b5ce035de636a1; tested staged tree 374e9559f51ed19704400ffc9ba8b9b8f054ae65; tested Desk subtree a24aab0392808d01fe21990f2c059ae419290668. Patch SHA256 5abf3078908e45ecaed20636f98c4a594dda741f23caf4adea97acc39a09cce9. Candidate source was originally verified at 34177a9a81b6c6f070b7d6c2bab1ead0501ac773; intervening session-only changes did not affect Desk.

Only local recovery: active view serial or parked origin serial; never reopen a reader, query an operation, or send/retry anything from the dialog. Exact current witness is rechecked before explicit local discard. Each new dialog opening has unique scope and destructive/copy buttons change identity on witness replacement. Explicit discard is irreversible local loss, not undo of a sent operation. Keep working or Escape restores previous focus when still valid. Copy raw draft exactly; operation receipt copy gives actual ID/login/change and safe typed host/owner/name, omitting live route/raw remote URL. Unsent draft account is unknown. Existing answers may settle while dialog open. No persistence, Home/Details changes or live providers. Scope is a quit safeguard, not durable draft recovery.

## Actual XPS scripted evidence

On exact tested 1a92 integration, run cargo test --locked -p ev-desk --test desk pull_requests:: -- --nocapture. 48/48 pass. Same final source at34177 strict cargo clippy --locked -p ev-desk --test desk -- -D warnings exit0. Exact current-base targeted mutation removed only the call to prompt_pull_recovery, leaving other code unchanged: 8/8 fail at actual host Quit, "Quit lost a pull request draft" (exit101). Restore staged source, same tree checked, targeted 8/8 green. Fake HTTP providers only.

Coverage: active/parked, exact whitespace text, copy, keep/re-Quit/discard/clean Quit. Actual Escape restores original editor; press started in old dialog then Escape/reopen/release doesn't discard. Hidden Changes and confirmed missing/denied read (no visible fields) recover without reopening. Two distinct PRs on same repo keep exact independent drafts and targets; displayed host and checkout root. Actual old remote route retired by replacement, no old/local/new provider calls from recovery. Uncertain receipt copied with exact operation ID and login/change, no POST or retry/operation GET beyond initial write. A held write's accepted response may settle while the modal is open: newer draft remains, stale discard press does not clear it. Cmd-Enter input delivered before opening is suppressed (the toolkit correctly does not replay submit as a text edit); no new provider write. Underlying Cmd-Enter and text while modal active cannot submit or edit; provider call counts unchanged. No physical UX/presentation claim.

## Mac Release warm reader performance

Baseline 34177 and identical final candidate production source; later1a92 delta session-only. Task-only probe.patch is not a product change. Both build with cargo test --locked -p ev-desk --release --test desk_no_alloc --no-run, same local fixture and external task-owned Release target. Existing a_steady_pull_summary_frame_allocates_nothing gate reports 0 allocations in both summary and merge-confirm state on both builds. Six AB/BA pairs, each process measured 100k warm scripted NullPresenter summary frames, zero allocations and zero requested bytes for all 12 runs.

Base times ms: 736.253,726.368,727.569,730.163,721.049,726.136; candidate 723.880,718.372,720.218,723.134,723.071,720.705. Median 726.969→721.888ms (-0.70%, trivial variation, not a speedup claim).

Three real EV Profiler paired captures per build, same fixture/test-thread selected each time, binary SHA256 9a2fc2f40cf9cd22422573d4bcb667789e7636ea3ec51b199a396682f617d686.
ev-profiler record DIR -- BINARY dot_quit_pull_summary_warm_profile --ignored --exact --nocapture
ev-profiler top DIR --sort total --limit 0; ev-profiler summary DIR
Selected task samples: 734/736/733→736/733/737. review_page inclusive 442/441/427→445/444/436ms, about 59–60% of samples; build_underlay inclusive 540/539/546→547/546/557ms, close statistical attribution. Real sampled CPU, no physical FPS, input-to-display or compositor-latency claim. Six actual exported samples.xml copies gzip exact bytes; original hashes in xml/XML-SHA256SUMS.txt. Each contains one respective task-owned test PID (not other processes), paths only task scratch/system, no secret-pattern matches. No raw trace bundles included.

Release binary SHA256:
base d905abb3bd4f6fcd80692267baa8eae7d23116fe401d399bee55e37b58d5b8c9
candidate e9ab856908e62617ad52a7160ffb673ae3a1ed2d316a53fb0d5b89e861650ef5
