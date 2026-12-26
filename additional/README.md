# Additional exact-head targeted verification

Actual final PR pin a061cc55 and ev-live source unchanged from 1b1f8c870. In the scratch checkout only Desk transcript source and test contain the documented focused escape candidate. Mac Rust 1.99.1. cargo test --locked --release -p ev-live --lib --test derive_allocs -- --test-threads=1: 309 library passed (1 preexisting ignored), all 3 derive allocation tests passed. No claim about other integration targets.

Reused the candidate scratch Desk test binary from focus-fix proof for unrelated actual Rig controls: work-rail 3+1 tests, goal 3 tests, feed group edge 10 tests all green. These production paths are unchanged from exact PR head, but binary includes tiny independent transcript focus fix. Not current-main integration or physical/native timing.
