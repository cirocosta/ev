# Parity: launch

The command line, the single instance and its handoff, the viewer's
records, the panic log, environment variables, packaging, the feed
showcase, and the developer tools (checks and perf). How to read the
columns is in [Parity](parity.md). Paths are relative to `crates/`.

This is the area with the most code in the tree: `ev-desk/src/` holds
the command parser, the paths, the instance, the records, the shortcuts
file, the panic log, and the `sessions` and `dump` commands, all tested
on Linux. The window is built (`ev-desk/src/window.rs`); only `sound-test` and
`dictation-preview` still exit 2 with `the window is not built yet`.
Records are in [workspace](parity-workspace.md); shortcuts are in
[commands](parity-commands.md). `ev view` and the packaging scripts start the binary `ev-view`, which
the crate `ev-desk` builds on this branch.

## Command line

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| No argument opens the window or brings the running viewer to the front | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `ev-desk/src/cli.rs` `window_commands`; interaction: `ev-desk/tests/desk.rs` `a_second_launch_activates_opens_and_waits_for_unlisted_sessions` | None | A second launch raises the running window at its next event; the window exists now |
| `open ID` opens the session with that ID or the first listed session whose ID starts with `ID`, on any machine | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `cli.rs` `open_needs_a_session_and_refuses_flags`; interaction: `ev-desk/tests/desk.rs` `a_second_launch_activates_opens_and_waits_for_unlisted_sessions` | None | Opens the first listed session whose id starts with the prefix, on any machine |
| `open` does not check that a prefix is unique, and shows no error when nothing matches; it opens the session if a machine lists it later | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Missing | None | None | |
| `open --local ID` opens a session on the local server; it needs the full 32-character ID | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented (`ev-desk/src/cli.rs`) | unit: `cli.rs` `full_id_is_lowercase_hex_of_32` | None | Not in the overview table; `ev view DIR` forwards it |
| `settings` opens the Settings page | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | In progress | unit: `cli.rs` `window_commands` | None | Parsed; no Settings page |
| `sessions` prints the sessions of every machine and exits, with no window | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented (`ev-desk/src/sessions.rs`) | unit: `ev-desk/src/sessions/tests.rs` `the_listing_has_the_columns_the_old_command_printed` | None | |
| `sessions` finds a session by ID prefix and prints `unreachable: WHY` for a machine that fails | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `sessions/tests.rs` `a_session_is_found_by_prefix_on_the_machines_that_answer` | None | |
| `sessions` without a server fails cleanly and quickly | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | `ev-desk/tests/cli.rs` `sessions_without_a_server_fails_cleanly_and_quickly` | None | |
| `dump [--full] FILE` prints a file of session events as text and exits | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented (`ev-desk/src/dump.rs`) | `ev-desk/tests/cli.rs` `dump_prints_a_journal` | None | Prints the new row model, so the text differs from the old dump |
| `dump` output matches the checked-in golden files for every fixture | [Architecture: The view model](../ev-view/architecture.md#the-view-model) | Implemented | `ev-desk/tests/golden.rs` `dump_matches_the_golden_files` | None | New goldens (`tests/golden/*.txt`, `*.full.txt`) |
| `dump --full` keeps visible multiline text but never private replay, reasoning or recalled facts; without it, rows under a closed fold are left out | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `ev-desk/src/dump/tests.rs` `private_context_never_reaches_the_dump` | None | |
| `dump --live ID` prints a session as its server has it now; a partial replay is refused | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `dump/tests.rs` `live_refuses_a_partial_replay` | None | |
| A bad line stops `dump` with `FILE:LINE: why`; blank lines and an empty file are fine | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `dump/tests.rs` `errors_name_the_file_and_the_line` | None | |
| `dump` takes its options in either order; `--` ends options; `dump --help` prints its usage and exits 0 | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | unit: `cli.rs` `dump_accepts_options_in_either_order` | None | |
| `showcase` opens the feed showcase and needs no server | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Missing | unit: `cli.rs` `simple_commands` | None | Parsed; prints `the window is not built yet` and exits 2 |
| `sound-test` and `dictation-preview` (macOS only) | [Development: Build and run](../ev-view/development.md#build-and-run) | Missing | unit: `cli.rs` `simple_commands` | None | Parsed only |
| `perf ...` runs the perf harness, only in builds with the `perf` feature; without it, status 2 | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | `ev-desk/tests/cli.rs` `no_perf_cases_without_the_feature` | None | |
| Any other argument prints the usage line and exits with status 2 | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | `ev-desk/tests/cli.rs` `an_unknown_command_prints_usage_and_exits_2` | None | |
| `ev view` starts the new viewer binary beside `ev`, or the one on `PATH`, and returns at once for a window | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented | `scripts/desk-smoke.sh` step 2; `ev-cli/tests/executable.rs` | None | The crate `ev-desk` builds `ev-view`, which `ev view` starts beside `ev` |
| `ev view DIR` creates a session on the local server and opens it; `--resume ID` opens an existing one; `ev view -- NAME` opens a directory named like a command | [Overview: Launch the viewer](../ev-view/README.md#launch-the-viewer) | Implemented | `scripts/desk-smoke.sh` step 4 | None | `ev-cli` creates the session; the viewer receives `open --local ID` (`ev-desk/tests/cli.rs` `every_window_form_is_accepted_with_the_environment_ev_adds`) |
| `ev view` starts a local server if none answers on `$EV_STATE/ev.sock`; the viewer never starts one | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Missing | None | None | `ev-cli` behavior, unchanged |
| If the viewer binary is missing: `cannot start ev-view: ...; install it beside ev, as make install does on macOS only` | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented | `ev-cli/tests/executable.rs` (the `cannot start ev-view` case) | None | `ev-cli` behavior, unchanged |
| Exit statuses: 0 done or handed off, 1 failed, 2 bad command line or unavailable command, 70 after a panic | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Implemented (`ev-desk/src/app.rs`) | unit: `ev-desk/src/app.rs` `a_bad_command_line_is_status_2` | None | |

## One instance

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Only one viewer runs per combination of `EV_STATE`, settings file, `CODEX_HOME` and `HOME` | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented (`ev-desk/src/instance.rs`) | unit: `ev-desk/src/instance/tests.rs` `two_owners_cannot_coexist` | None | A lock file and a socket in `$EV_STATE` |
| Launches whose four values differ are independent | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | unit: `instance/tests.rs` `identities_that_differ_are_independent` | None | |
| A second launch hands its request (activate, open a session, open Settings) to the running viewer and exits 0 | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented | `ev-desk/tests/cli.rs` `a_second_launch_hands_its_request_to_the_owner_and_exits_0` | None | |
| Every request kind reaches the owner in order | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented | unit: `instance/tests.rs` `every_request_kind_is_delivered_in_order` | None | |
| The running viewer acts on the request: raises the window, opens the session, shows Settings | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented | interaction: `ev-desk/tests/desk.rs` `a_second_launch_activates_opens_and_waits_for_unlisted_sessions` | None | Raises the window, opens the session, shows the Settings page (which is a stub) |
| A crashed owner, a stale socket file or a hung owner (2 s) does not block a new launch | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | unit: `instance/tests.rs` `a_crashed_owner_is_replaced` | None | New robustness rules |
| A socket path too long for `sun_path` falls back to a private directory in `/tmp`; the directory of another user is refused | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | unit: `instance/tests.rs` `a_long_state_path_falls_back_to_a_private_tmp_directory` | None | New |
| A bad or slow client cannot wedge the owner; a full queue is a busy reply | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | unit: `instance/tests.rs` `a_full_queue_is_a_busy_reply_not_a_hang` | None | New |

## Environment, panic log, PATH

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| `EV_STATE` (default `~/.local/state/ev`), `EV_HOME` (default `~/.ev`) and `CODEX_HOME` name the files; empty is unset; a relative path is made absolute | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented (`ev-desk/src/paths.rs`) | unit: `paths.rs` `overrides_win_and_empty_is_unset` | None | |
| The server socket is `$EV_STATE/ev.sock`; the settings file is `$EV_HOME/settings.json` | [Overview: How the viewer finds the server](../ev-view/README.md#how-the-viewer-finds-the-server) | Implemented | unit: `paths.rs` `defaults_come_from_home` | None | |
| Without `HOME` the command fails, even with overrides | [Development: Build and run](../ev-view/development.md#build-and-run) | Implemented | unit: `paths.rs` `missing_home_is_an_error_even_with_overrides` | None | |
| `EV_VIEW_THEME=light` or `dark` overrides the system appearance | [Development: Build and run](../ev-view/development.md#build-and-run) | Model only (`Env.theme`) | unit: `paths.rs` `theme_sounds_and_dictation` | None | Parsed; no window uses it |
| `EV_VIEW_SOUNDS=0` turns notification sounds off; `EV_VIEW_DICTATION=0` keeps the key tap off | [Development: Build and run](../ev-view/development.md#build-and-run) | Model only (`Env.sounds`, `Env.dictation`) | unit: `paths.rs` `theme_sounds_and_dictation` | None | Parsed; no sound or tap exists |
| `EV_VIEW_TRACE` takes `1`, `json`, `signpost`, `chrome:PATH`, `presentations` | [Development: Trace frames](../ev-view/development.md#trace-frames) | Model only (`Trace::parse`) | unit: `paths.rs` `trace_lists` | None | Parsed; nothing traces frames |
| A panic on any thread appends one line (UTC time, thread, location, message) to `$EV_STATE/logs/view.log` | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Implemented (`ev-desk/src/log.rs`) | unit: `log.rs` `a_panic_on_any_thread_appends_a_record` | None | |
| `RUST_BACKTRACE=1` adds the backtrace after the record | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Implemented | None | None | No test sets the variable |
| At start a log over 1 MiB is copied to `view.log.1` and emptied in place; it is checked at no other time | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Implemented | unit: `log.rs` `rotate_moves_a_large_log_aside_in_place` | None | A holder of the lock keeps the log |
| A panic under a window callback shows the alert `ev stopped after an internal error` naming the log and exits with status 70 | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Missing | unit: `log.rs` `the_exit_status_is_ex_software` | None | `exit_after_panic` exists; nothing calls it and no alert exists |
| A panic in a task on another thread exits 70 with no alert | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Missing | None | None | |
| The viewer that `ev view` starts appends its stderr to the same log | [Development: Read a panic](../ev-view/development.md#read-a-panic) | Implemented | `ev-cli/src/view.rs` `a_spawned_viewers_stderr_appends_to_the_log` | None | `ev-cli` does it; the viewer writes its panics to the same log |
| An app opened from Finder takes `PATH` from the login shell (`EV_LOGIN_PATH=1`), cached in `$EV_STATE/login-path`, refreshed in the background | [Overview: PATH in the app](../ev-view/README.md#path-in-the-app) | Implemented | `ev-cli/tests/login_path.rs` | None | `ev-cli` does it for `ev view --exec`; the bundle launcher is `packaging/macos/ev-launch` |
| `EV_LOGIN_PATH=0` turns it off; the `ev-view` wrapper passes the terminal's `PATH` | [Overview: PATH in the app](../ev-view/README.md#path-in-the-app) | Implemented | `scripts/test-local-app-install.sh` (`test_gui_wrapper`) | None | The wrapper passes `EV_LOGIN_PATH=0` |

## Packaging and developer tools

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| `make install` on macOS builds `ev` and the viewer and installs `~/.cargo/bin/ev`, `~/Applications/ev.app` and an `ev-view` wrapper | [Overview: Install](../ev-view/README.md#install) | Implemented | `scripts/test-local-app-install.sh`; run by hand with scratch `BINDIR` and `APPDIR` | None | `make view` builds the crate `ev-desk` |
| `BINDIR`, `APPDIR` and `INSTALL_VIEW=` change what installs where | [Overview: Install](../ev-view/README.md#install) | Implemented | `scripts/test-local-app-install.sh` (`test_cli_only`, `test_literal_appdir`) | None |  |
| The bundle declares macOS 13.0 as its minimum | [Overview: Install](../ev-view/README.md#install) | Implemented | `packaging/macos/test.sh` `test_plist` | None | Now 14.0; `bundle.sh` accepts binaries targeting up to 14.0 |
| The installed app runs `ev view --exec` with the absolute path of the installed `ev` | [Overview: Install](../ev-view/README.md#install) | Implemented | `scripts/test-local-app-install.sh` (`test_bundle_launcher`) | None |  |
| `make macos-app` writes `dist/ev.app` and `dist/ev-VERSION-macos-ARCH.zip`, signed for local use and not notarized | [Overview: Install](../ev-view/README.md#install) | Implemented | `packaging/macos/test.sh` with `EV_TEST_MACOS_APP` | None | `bundle.sh` run by hand with scratch directories; the bundle verifies |
| The `ev-view` wrapper runs `sessions`, `dump` and `perf` directly and opens the app through Launch Services for everything else | [Development: Package and sign](../ev-view/development.md#package-and-sign) | Implemented | `scripts/test-local-app-install.sh` (`test_foreground_commands`) | None |  |
| Signing uses the bundle identifier `dev.ev.view` so Accessibility and Microphone grants survive a rebuild; `make signing-setup` creates the local identity | [Development: Package and sign](../ev-view/development.md#package-and-sign) | Implemented | `scripts/test-local-app-install.sh` (`test_signing_identity`) | None |  |
| `make macos-test` checks shell syntax, the plist identity, the launcher and invalid versions | [Development: Package and sign](../ev-view/development.md#package-and-sign) | Implemented | `make macos-test` | None |  |
| `make view-check` and `make view-test` run format, clippy and tests on the viewer crates | [Development: Tests](../ev-view/development.md#tests) | Implemented (`Makefile`: `desk-check`, `desk-test`) | None | None | Make targets; not run by this page |
| `make view-perf` runs every case and compares it to a baseline; `make view-perf-baseline` records one | [Development: Measure](../ev-view/development.md#measure) | Implemented (`Makefile`: `desk-perf`) | `ev-desk/tests/cli.rs` `perf_runs_the_registered_cases_against_a_baseline_path` | None | Baseline is `perf/desk-baseline.json` |
| A case fails as SLOWER (p95 over 30% and 50 us), OVER BUDGET, or by allocation or instruction counts; a loaded machine downgrades timing failures | [Development: Measure](../ev-view/development.md#measure) | Implemented (`ev-gauge/src/compare.rs`, `load.rs`) | unit: `compare.rs` (inline tests) | None | The MAX rule and the 20 us floor differ in detail |
| `--history`, `--write-counts`, `--provisional`, the perf lock file, and `alloc-sites` | [Development: Measure](../ev-view/development.md#measure) | Missing | None | None | |
| The idle check lets 180 frames pass over an idle window and asserts it drew none | [Development: Tests](../ev-view/development.md#tests) | Missing | None | None | `desk.idle` is a perf case in the design |

## Feed showcase

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The showcase window draws the feed from fixed, synthetic events with no server, tool or model | [Showcase](../ev-view/showcase.md) | Missing | None | None | The checked-in journals (`ev-live/tests/golden`) are the new fixtures |
| Ten scenarios: Files & search, Lifecycle, Structured tools, Conversation & plan, Approvals, Coordination, Tests & compaction, Large goal, Paused goal, Mode transitions | [Showcase: Scenarios](../ev-view/showcase.md#scenarios) | Missing | None | None | Needed to compare both viewers state by state |
| Appearance (Light or Dark), Feed width (780 px or 360 px) and Expand or Collapse tools change how a scenario draws | [Showcase: Controls](../ev-view/showcase.md#controls) | Missing | None | None | |
| Every path that would reach a server is a no-op; disclosures and copy still work | [Showcase: How it works](../ev-view/showcase.md#how-it-works) | Missing | None | None | |
| It does not join a running viewer or load the saved layout; Cmd-Q closes it | [Showcase: How it works](../ev-view/showcase.md#how-it-works) | Missing | None | None | |
