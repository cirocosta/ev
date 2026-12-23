# EV #2131 — Native simulator visual evidence

Synthetic local HTTP fixture, iPhone 17e, iOS 27.2. No private sessions,
account data, real provider, or physical device claims.

- before-menu.png: frame from the failing XCTest recording on main 3f92ebdd,
  one initial 503; Schedules missing. The subsequent main commit a46b05f8
  also removes internal assistant details, so that unrelated menu change is
  visible in the after capture.
- after-menu.png: exact candidate 9f2ae02b, Schedules remains reachable
  following the initial transient failure.
- retry.png: exact candidate, second HTTP 503 after opening Schedules;
  the user can explicitly retry.
- recovered.png: exact candidate after retry; active schedule shown.

The green images are native XCTest attachments, not simulations or FPS data.
