# Follow-up verification after requested review fixes

Exact 07b8405301e0752e47876e78c0cfec8f5751d1e8 on XPS Linux: warning-free locked offline cargo check of CLI, server, session, client; catalog tests 2/2 (new persisted v10 upgrade fixture plus durable projection); script/doc targets pass. Docs now include explicit before-upgrading and recovery guidance; stale Linux helper removed.

Exact subsequent f1826df8361fd146f2da159e2c26998b53b7b95e on Mac 27.2.1, fresh locked release server build: volume API selection 4/4 (prior failing test now passes), archive 14/14, route-index/dispatcher 5/5. Trust-context change is independently verified by existing fixture and no external targets. No real SSH bootstrap or production runtime touched. Earlier retirement-preflight scaling concern remains separate.

Full ordinary server unit suite on exact f1826df8, XPS Linux, locked offline debug, 4 test threads: 421 passed, 0 failed, 8 ignored, 12.98 s test runtime (compile separate). No live acceptance tests were invoked. Supersedes the earlier partial server test count at the prior draft head.
