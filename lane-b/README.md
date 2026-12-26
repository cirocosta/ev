# Lane B/D verification

PR head a0c828446490a74156bf7812a821c84839e1f605; integration on main 88286f054cc345add8c0b2c40b88e451d8904648: local commit c12404f277bf2999de313ad37f7cc4a05f791844, exact merge-tree aa28fa48f67b86d89717aef774d610baff31a1e3. No branch rewrite.

The XPS full session and server suites at 877a828a9 passed 1190 and 422 with 2 and 8 existing ignores, respectively. XPS live archive integration 11/11 and Linux Desk compilation passed. Those three crates' source subtrees are unchanged at final PR head, per source-equivalence.txt. The first integrated Mac Desk copy run passed 55 archive tests; one slash test expected only /archive from /arc, but /search is also a valid substring match. The test assertion was corrected without changing implementation, and the final integrated archive (55) and slash (47) suites both pass, including copy assertions. XPS integrated lifecycle 43/43, server API 163 passed/1 ignored, live archive 11/11, and Linux-preview Desk check passed. All 2,346 tracked source-file SHA256 checksums match the integrated Mac checkout (xps-tree-verification.txt). Mac integrated archive-error unit 1/1 passed. Mac Swift frontend parse passed; not an app simulator or physical device test.

Commands:
- XPS: cargo test --locked --offline -p ev-session --lib -- --test-threads=1
- XPS: cargo test --locked --offline -p ev-server --lib -- --test-threads=1
- XPS: cargo test --locked --offline -p ev-live --test live archive_ops -- --test-threads=1
- XPS: cargo check --locked --offline -p ev-desk --features linux-preview
- XPS integrated: cargo test --locked --offline -p ev-session --lib lifecycle::tests -- --test-threads=1
- XPS integrated: cargo test --locked --offline -p ev-server --lib api::tests:: -- --test-threads=1
- XPS integrated: cargo test --locked --offline -p ev-live --test live archive_ops -- --test-threads=1
- XPS integrated: cargo check --locked --offline -p ev-desk --features linux-preview
- Mac integrated: cargo test --locked --release -p ev-live --lib archive_ops:: -- --test-threads=1
- Mac integrated: cargo test --locked --release -p ev-desk --test desk archive -- --test-threads=1
- Mac integrated: cargo test --locked --release -p ev-desk --test desk slash:: -- --test-threads=1

All planned integration checks completed. No physical UI frame latency, runtime performance improvement, or production state change is claimed; the changes are type-level removals, ignored arguments, and corrected static copy.
