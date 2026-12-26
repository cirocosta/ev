# #2339 evidence

- Exact branch head: a017838ea0e229fdd7465328933312881dbcb86e.
- Initial base: 88286f054cc345add8c0b2c40b88e451d8904648.
- Candidate after #2337 and Swift-only #2340: c2cb2b27a1ad404f99d6345c77b261d773dcc805; tree 97e4bcc78fa54aad37b8a40fe2e4dfbd29a895e9; Rust subtree 8e1b6d7f09d4b861d7f74df3e4f729257a962402.
- Mac initial branch exact scope, release builds `cargo test --locked --offline --release -j2 -p ev-protocol -p ev-client -- --test-threads=1`; `cargo test --locked --offline --release -p ev-live --test live archives:: -- --test-threads=1`; `cargo test --locked --offline --release -p ev-desk --test desk feed_turn_rows:: -- --test-threads=1`. All pass.
- Bench build: matched built-in message_fold release benchmark (`cargo bench --locked --offline --bench message_fold -p ev-protocol -j2 --no-run`), separately compiled binaries saved. A first baseline build incorrectly reused shared target artifacts (same binary hash; discarded). Forced baseline build by touching base protocol files and independently verified distinct hashes before measurements. No measurements yet.
- These are CPU and scripted interaction tests. No physical-frame/FPS claim.
b87309bcd088e151c32e17f510016bdd72fec446f0f41fb6c99d4711947518e7  /tmp/dot-ev2338-c.JBCweJ/message-fold-base
d2e5b46171330f9f3e2e2c6dae0687baee48b9593a338cdfb2e91760517feb1e  /tmp/dot-ev2338-c.JBCweJ/message-fold-head
