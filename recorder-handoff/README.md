# Why the single-thread test hung

During `make view-test` with `RUST_TEST_THREADS=1` on the projected ev #2020 tree `b3c26bec78e9ef5b9de690cd46e25a5c884d4b93`, I took macOS samples of both processes. The test code in `persist.rs` and `instance/tests.rs` was unchanged from ev `1f4a058e55260c502d7ed038f10243e3bac29517`. I imported track 2 from each into the EV UI profiler. The parent was waiting for a line on child stdout. The child was waiting for a byte on stdin. The sample counts below are blocked stacks. They do not measure CPU time.

| Parent, 161/161 in read | Child, 163/163 in read |
| --- | --- |
| ![parent waits for a line](parent.png) | ![child waits for a byte](child.png) |

I then ran the original child directly on temporary data with two release bytes supplied up front. [Captured output](output.txt) starts each case with the requested test-thread count and exit status. One thread joins the first marker to the libtest prefix. Two put it on its own line. The parent's exact comparison explains the deadlock. I terminated the stuck child after collecting the samples.

## Reproduce the fix

At `988189e23cacc9a43e40bd16e1cfed8ebc251fd9`, run this command with each value of `RUST_TEST_THREADS`. The parent still verifies exact lines and checks the cross-process behavior.

```sh
RUST_TEST_THREADS=1 cargo test --offline --locked -p ev-desk --lib -- --exact \
  persist::tests::isolated_process_handoff \
  persist::tests::recorder_payload_before_manifest \
  instance::tests::a_crashed_owner_is_replaced
```

[16 invocations of the same test binary](repetitions.txt) passed, eight each with one and two threads. Each had an external 25-second timeout. The three tests passed once more via Cargo. The wider instance and persistence selection passed 64 tests and ignored one. All runs used synthetic temporary state on macOS.
