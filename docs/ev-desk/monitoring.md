# Monitoring windows

A monitoring window reads one pull request in its own app instance. It keeps
several reviews in sight without sharing the workbench's tabs, layout or
records. The target is the configured machine, the absolute checkout root, the
expected GitHub repository, and the pull request number.

## Launch

```sh
ev view monitor --root DIR --repo OWNER/NAME --number N [--machine NAME]
```

- `--root` is the absolute checkout root as that machine sees it. The viewer
  never resolves it: a path on another machine means nothing here, and Launch
  Services changes the working directory of the app it starts. A trailing
  slash is not part of the target.
- `--repo` pins the GitHub owner and repository name, ignoring case. It does
  not pin the GitHub host. The target machine resolves the checkout's host;
  the window refuses to read a pull request under a different owner or name.
- `--number` is the pull request number.
- `--machine` is a machine name from `ev machines`. Without it the window
  reads this machine, under the name discovery gives the local server.

The window is another app instance, not another tab. Two packaging layouts
reach it through Launch Services:

- The local install (`packaging/macos/install.sh`) puts an `ev-view` wrapper
  beside `ev`. The wrapper hands every window launch to
  `/usr/bin/open -n -a ~/Applications/ev.app` with the caller's `EV_STATE`,
  `EV_HOME`, `CODEX_HOME`, `HOME` and `PATH`, and Launch Services starts
  the app's executable, the signed viewer, directly.
- The bundle (`packaging/macos/bundle.sh`) has its own `ev` inside the app.
  That CLI hands a monitor launch to `open -n -a` the same way, instead of
  execing the bundled viewer as it does for the other window commands.

An unbundled development build has no app to open: it starts a second process
of the viewer directly. That process reads the same server, but it is not an
app instance.

## Identity and handoff

The instance key is the workbench key plus the target, so one app instance
reads one target: `$EV_STATE/viewer-m-KEY.lock` and `.sock`. The workbench
keeps the key it always had.

A repeat launch for the same target finds the lock taken and sends the full
target to the running window, then exits 0. The window compares machine, root,
repository and number before it treats the request as its own; a request for any
other target is ignored, with a line on the viewer's stderr. The key alone is a
hash, so it does not decide this.

A matching request brings the window forward. If its reader tab was closed, the
request opens that target's reader again, from the target the window was started
with. An open reader keeps its pane, scroll and conversation: the handoff raises
the window and does not read the pull request again; the reader's own Refresh is
how it reads again.

## What the window keeps, and what it does not

- It opens the pull request's reader tab and nothing else: no session tabs and
  no restored workbench tabs.
- It opens no records writer, shared or isolated. Neither `view-workbench/`
  nor `view-workbench-v2/` is opened or locked, so it cannot hold the
  workbench's writer, and nothing it does is saved: no tabs, layout, seen
  times, placement, scroll anchors or drafts survive it.
- It names no settings file, so the Settings page shows defaults and cannot
  change them.
- It starts no dictation host.
- `--isolated-workbench monitor ...` is refused: a monitor has no workbench to
  isolate.
- It uses the server of `$EV_STATE`, so the pull request read, the machine
  route and the GitHub credentials are the workbench's. Nothing process-local
  is serialized into the launch, and no credential travels on the command
  line.

## Close and quit

Close the monitor window or use Cmd-Q to quit that monitor instance. A launch
for the same target after it quits opens a new window. Closing one instance
never closes the workbench's window or its instance.

Closing the pull request's tab does not close the window: it stays open with
no tab. A repeat launch for the same target opens the reader again, using the
target the window was started for; nothing the closed tab held, such as its
reading position, is restored.

## Limits and the next increment

- The window's title bar stays `ev`; the tab reads `#N Title` once the
  conversation has loaded.
- A new instance opens at the default size. A monitor keeps no placement.
- This is not tab detachment: a tab cannot be dragged out into a monitor, and
  a monitor's tab cannot be moved into the workbench.
- The reader's own actions, such as Start session, stay available in a
  monitor; the pull request itself is read-only.
- Only the command launches a monitor. The pull request tab does not yet have
  a New Window action; that is the next increment, using the same target and
  the same Launch Services route.
- The key uses the machine as it was named. A window started without
  `--machine` and one started with the local machine's name are two
  instances, even though both read this machine.
- A machine that discovery does not know leaves the window open on the
  reader's failure and Retry, the same as a pull request read elsewhere.

## Verification

| What | Where |
| --- | --- |
| Parsing, required flags, refused targets | unit: `crates/ev-desk/src/cli.rs` `a_monitor_names_its_pull_request` |
| Target validation, key tag, handoff identity | unit: `crates/ev-desk/src/monitor.rs` |
| One instance per target, repeat-launch handoff | unit: `crates/ev-desk/src/instance/tests.rs` `a_monitor_is_its_own_instance_per_target` |
| No records writer, no settings files, no dictation | unit: `crates/ev-desk/src/entry.rs` (macOS) `a_monitoring_window_keeps_no_workbench` |
| Starts on the pull request's reader only | `crates/ev-desk/tests/desk/monitor.rs` `a_monitoring_window_opens_only_its_pull_request` |
| A checkout that resolves to another repository is refused | `crates/ev-desk/tests/desk/monitor.rs` `a_monitoring_window_refuses_another_repository` |
| A named machine reads the checkout there, not here | `crates/ev-desk/tests/desk/monitor.rs` `a_monitoring_window_reads_the_machine_it_names` |
| Handoff compares the whole target; a matching one reopens a closed reader and focuses before its read returns | `crates/ev-desk/tests/desk/monitor.rs` `a_monitoring_window_answers_only_its_own_pull_request` |
| A handoff on an open reader keeps its pane, reading position and content | `crates/ev-desk/tests/desk/monitor.rs` `a_matching_handoff_keeps_the_open_reader_and_its_reading_position` |
| Launch Services arguments for the bundle layout | unit: `crates/ev-cli/src/app.rs` (macOS) `a_monitor_goes_to_launch_services_with_the_viewers_place` |
| Both package wrappers forward a monitor without installing | `sh packaging/macos/test.sh` |

Not covered by these tests: no native window was created and no real
Launch Services launch was run, because that needs the desktop. Dock tiles,
menus and the cadence of several native monitors were not measured. A local
install must be made with `make install` to exercise the installed route by
hand.
