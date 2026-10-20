# Working on ev

- A session is its event log. Change behavior through events and the one fold in `internal/event`; never add a second source of truth or a snapshot.
- Keep it small: the standard library first, no new dependency without a strong reason, no abstraction for one caller. Delete code the design no longer needs.
- One goroutine owns mutable state (a session's mutex, the terminal loop); network and disk work runs elsewhere and reports back. Never block that owner.
- Process-wide state is shared by all sessions: no `os.Chdir`, `os.Setenv`, or umask changes; pass directories and environments explicitly.
- Test what can break: the fold, recovery, concurrency, the security boundaries. Skip tests that restate the code. Prove a bug with a failing test before fixing it.
- Verify behavior live: `make install` (on macOS it also builds ev-view; add `INSTALL_VIEW=` to skip it when you did not change `view/`), then use `ev` for real, locally and against the other machine (see CONTRIBUTING.md). Experiment with your own `EV_STATE` and port.
- For a design or a large change, write the plan first and have a fresh reviewer critique it; after the change, get an independent review and fix what it finds.
- `make fmt check test` must pass. Functions stay under cognitive complexity 10: split by responsibility, not by line count.
- Write for the reader: short comments that say why, lowercase in code; error messages that tell the user what to do next.
