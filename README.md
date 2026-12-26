# EV #2343 canonical input acceptance

PR head df5d5ef495dd842569847308341b50073bf9110d; base 1c2d6722578cf6443fd4c40ef8d5334f24e64f12 and tree e5211cee3d558a38e085c851a624f5aa9ca8d026.

## Red/green

On the untouched base, overlay only the final regression test (not implementation) and run the Rust and Swift test filters below. Old Rust accepted a malformed nonblank response; old Swift accepted a sequence-only nonblank response and a malformed blank acknowledgement. The new candidate passes both positive controls, retains a real sequence-bearing blank no-op, validates identity and lineage, and does not retry a malformed success. A local server fixture confirms durable receipt identity and blank no-op; the remote-child tests also prove the malformed success can be reconciled through existing read-only journal lookup with one original submission. No external provider used.

## Commands and results

XPS (Linux):
- Baseline cargo test --locked --offline -p ev-client --lib nonblank_input_requires_the_same_receipt_on_every_transport -- --test-threads=1 (exit 101, expected test failure).
- Candidate cargo test --locked --offline -p ev-client --lib -- --test-threads=1 (248 passed, 3 existing ignored).
- Candidate cargo test --locked --offline -p ev-server --lib api::tests::input_receipt -- --test-threads=1 (1 passed).
- Candidate cargo test --locked --offline -p ev-session --lib peers::tests -- --test-threads=1 (141 passed).
- Candidate cargo test --locked --offline -p ev-live --test client -- --test-threads=1 (64 passed).
- Final head cargo test --locked --offline -p ev-session --lib remote_children::tests -- --test-threads=1 (28 passed).
- Final head cargo clippy --locked --offline -p ev-client --all-targets -- -D warnings (passed).
- SHA256 of all 2,344 tracked files matches the local final Git tree.

Mac mini:
- Baseline swift test --package-path apps/ios/EvKit --scratch-path <isolated> --filter allNonblankInputsRequireCanonicalReceipts (expected failure, two expectations).
- Candidate swift test --package-path apps/ios/EvKit --scratch-path <isolated> (511 passed).
- cargo fmt --all --check and git diff --check passed.

The source under ev-client and EvKit is unchanged between the initial tested candidate and final head; only documentation and remote-child synthetic fixtures changed later. Exact final file hashes included. No native iPhone UI, live provider, deployment, or runtime performance claim. The timed path removes a redundant Value -> bytes -> Value conversion but this is not a benchmark claim.
