# EV #2184 iOS client evidence

Exact landed server base: 750aea948b262658a19243f4616aa2397b194638.
Client staged complete integration tree: ecd42be6455320d3ed8959d3e8a93614754672ea; iOS subtree e3fde14562844fbb812feafaa10991bb1c6670c3. Patch SHA256 fe54cad362f9f27544f35846ff4f0096f047447ac3b484a63bdd3d039b86e02e. The server-only base advance changed no iOS file.

Native simulator fixture (task-owned iPhone 18 Pro, iOS 27.2, Xcode 27.3; no live sessions or credentials):
`TEST_RUNNER_EV_GALLERY_VISUAL=1 TEST_RUNNER_EV_GALLERY_ONLY=linked-sessions xcodebuild test -project EvMobile.xcodeproj -scheme EvMobile -destination "platform=iOS Simulator,id=<task-fixture>" -parallel-testing-enabled NO -derivedDataPath <task-path> -only-testing:EvMobileTests/LinkedSessionsTests -only-testing:EvMobileUITests/GalleryTests/testLinkedSessionsShowObservedGroupsAndNavigate -only-testing:EvMobileUITests/GalleryTests/testEverySectionInEveryAppearance`.
`make test` inside apps/ios runs EvKit suite.
Earlier real AX interaction red: combined-test.log. Corrected V3 and V4 tests captured in native logs. Final landed screenshots are task-only gallery images, not a physical device or actual VoiceOver speech claim. Apple notes VoiceOver unavailable on Simulator: https://developer.apple.com/documentation/accessibility/performing-accessibility-testing-for-your-app . Visual snapshots are taken after live status is displayed; separate route verification can establish a button later. At most one visible-row verification around every 2 seconds plus status latency and 5-second TTL, so chevrons may rotate; no guarantee all rows are open simultaneously.

## SwiftPM Release replay
Baseline 2ffa623ad37e1c984f32b65dbe7498d58b0ea056, exact candidate V3 EvKit source (unchanged in V4 and landed). Both probes use an identical executable main.swift with path dependency on the checkout's EvKit, `swift build -c release`. Input events predecoded, not decode or GUI timing. Four AB/BA processes per mode/length, 11 repetitions each, discarded first three per process; 32 measured values. Ordinary 300k events p50 11.634→11.639ms, p95 11.835→11.757ms. Mixed 300k p50 11.601→11.674ms, p95 11.765→11.821ms. Mixed has one start and one update per 1000 events. Ordinary 30k noisy, p50 1.23→1.37ms and p95 3.114→3.094ms, not used to infer improvement. Mixed 30k p50 1.164→1.177ms and p95 1.184→1.194ms. No allocation or FPS claim.

EV Profiler binary SHA256 9a2fc2f40cf9cd22422573d4bcb667789e7636ea3ec51b199a396682f617d686, used read-only.
`ev-profiler record DIR -- ReplayProbe 300000 300 ordinary|mixed`, with Xcode DEVELOPER_DIR, then `ev-profiler top DIR --sort total --limit 0` and `ev-profiler summary DIR`.
90M events per capture: ordinary 3480→3485 samples (~3.48s both), mixed ~3.49s both. LinkedChildren.apply absent ordinary, 7ms inclusion/0.20% in mixed. Transcript.apply ordinary own 112→111ms, inclusive 1.74→1.86s; mixed inclusive 1.77→1.70s. Statistical attribution is not deterministic per-function duration. No physical frame timing.
