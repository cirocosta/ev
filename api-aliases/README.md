# H2: obsolete upload/worktree request aliases

Tracking issue #2338, H2. Initial audit on main 1c2d6722578cf6443fd4c40ef8d5334f24e64f12.

## Reference audit

Current Rust production upload owners: Desk's attachment/canvas operations use Hub::upload_bound and Source::upload with a frozen SubmitBinding, and ev-live's client requests use Client/Transport::upload_guarded. Swift production SessionCommands and StartPhotos both pass expectedIncarnation. The old raw upload overloads were test-only. Session::put_blob is still used in production by the owner-local runtime BlobStore; it and stored_blob/GET remain untouched.

Current worktree query is Operation::WorktreeWithConflicts; no production request emitted Operation::Worktree. Old references were server alias or fixture/galleries matching it. Answer::Worktree and actual Git::worktree logic remain unchanged.

## Red controls

Exact base 1c2d672, with only two tests added in a separate worktree (no request to an external service):
- `cargo test --locked --offline --release -p ev-protocol --lib worktree_queries_require_the_conflict_aware_operation -- --test-threads=1`: exit 101, the retired request still decoded.
- `cargo test --locked --offline --release -p ev-server --lib attachment_upload_requires_an_incarnation_in_the_route -- --test-threads=1`: exit 101, the retired attachment route was still registered. Pure router table lookup; no legacy write performed.

## Exact integration source

H1 PR head df5d5ef495dd842569847308341b50073bf9110d tree e5211cee3d558a38e085c851a624f5aa9ca8d026 exactly matches actual landed H1 main 2b4cf221596c5e1972a9e3d34cb4b1aad0929bdc. Local H2 integrated candidate 1c652daacced3d51c617111bc9cb6c110e3fb10d and unpublished H2 rebased head 0503e2a8bf8e9a7d6d1ef61c016f7ebf469010c6 have identical tree 517360975ddb184050930f84635b7790f530356f.

XPS source was exported from exact integrated candidate. Selected file SHA256 independently matched Mac and XPS:
```
a629d1dac167a82eb8c84c0b694f812e72c3d2b5aefadb07252f9e1aad0d150f  crates/ev-server/src/routes.rs
2dd2378b2c69bae64132a195a46f7ec7f843888380c625b3ca4aef3e724fa08e  crates/ev-client/src/lib.rs
1b766fd939ee043e38ab55c348394ad910591613e57cd2f0a7ad799828a73835  crates/ev-protocol/src/git_review.rs
```

## Verification

- Mac initial targeted Swift BlobTests 6/6.
- Mac full EvKit on rebased head: `swift test --scratch-path <task-owned-scratch>`: 511 tests in 24 suites passed. Existing CommandLineTools framework search-path warning; no test failure.
- XPS exact integrated `cargo test --locked --offline -p ev-protocol -p ev-client -- --test-threads=1`: protocol 178+189+1, client 248+5 / 3 ignored all pass.

No new active upload transfer path or worktree processing is introduced. Canonical callers use the same body, progress, owner-bound and conflict-aware behavior; the route table is one entry smaller. No latency gain or physical FPS claim is made; this is a compatibility cleanup with correctness evidence rather than a performance optimization.
- Exact XPS full server: `cargo test --locked --offline -p ev-server --lib -- --test-threads=1`: **423 passed, 8 ignored**. Includes dispatcher red→green and route index parity, attachment replacement/current upload and read, size cap, and input receipt with attached blob.
- XPS ev-live: `cargo test --locked --offline -p ev-live --test live uploads:: -- --test-threads=1`: **11/11**, includes guarded upload never falls back and no publication after replacement.
- XPS Linux Desk test compile: `cargo check --locked --offline -p ev-desk --features linux-preview --tests`: passed.
- Mac native-platform scripted Desk: `cargo test --locked --offline --release -p ev-desk --test desk repository_review:: -- --test-threads=1`: **33/33**. `cargo test --locked --offline --release -p ev-desk --test desk saved_chat_screenshots_draw_in_an_already_open_preview -- --test-threads=1`: **1/1**, actual loopback fixture server + local provider simulator; attachment upload, save and preview preserve bytes. No live provider or physical frame timing.

Initial strict Clippy found a test-only closure semicolon style warning; corrected before publishing. Final unpublished amended source head 94958198dd672a0c4b7a3a6916a9fe2a49e8fa24 tree bbfba0fcf3c23dc1b1897dad0caa4566b32e15bd, parent 2b4cf221596c5e1972a9e3d34cb4b1aad0929bdc. One semicolon insertion in crates/ev-client/src/tests.rs only relative to the already-tested 0503e2a source tree. File SHA256 on both Mac/XPS: 5669c652723e257ba40af5f469e5d06e7084a31664f463771381369c6f921793.

Final exact tree:
- `cargo clippy --locked --offline -p ev-protocol -p ev-client -p ev-server --all-targets -- -D warnings` passes.
- `cargo test --locked --offline -p ev-client --lib the_async_upload_posts_what_the_blocking_upload_posts -- --test-threads=1` passes.
- Formatting and diff-check clean.
