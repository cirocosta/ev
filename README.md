# ev

ev is a coding agent for the terminal. Its sessions live on a server: the
terminal is always a client. On your machine the server starts on demand.
On another machine, run `ev serve` for Tailscale, or `ev serve --listen ADDR` for
token-authenticated access, and connect to it with
`--remote`. The same session can be left, resumed, watched from a second
terminal, and continued after a network drop or a server restart.

Because every session is a log on a server, other clients can show it
too. ev-view is a native macOS app for the sessions of all your
machines: it follows each session live, tells you which ones wait on
you, shows the plan, the changes, and where the time went, and lets you
steer, answer, and review without a terminal.

![ev-view: a session with its plan, tool calls, and answer, and the inspector on the right](docs/images/ev-view-transcript.png)

See [docs/design.md](docs/design.md) for how it works.

## Get started

Install Go 1.27.1 or newer (see `go.mod`). From a checkout:

```sh
make install
```

Put the directory printed by `go env GOBIN` on your `PATH`, or
`$(go env GOPATH)/bin` when
`GOBIN` is empty. To try ev without installing it, use `make build`
and run `bin/ev` instead.

ev uses your Codex credentials. Log in once with the Codex CLI
(`codex login`); ev reads `~/.codex/auth.json` and never writes it. A
token saved in `~/.ev/codex-auth.json` is used first; ev keeps that one
fresh. `CODEX_HOME` moves `~/.codex`, as it does for the Codex CLI.

```sh
ev                         # start a session in the current directory
ev "fix the tests"         # start one with a first prompt
ev ask "what does this repo do?"   # one turn, answer on stdout
```

The default model is `gpt-6.1-sol` with `low` effort. `~/.ev/settings.json`
(`model`, `effort`) and the `EV_MODEL` and `EV_EFFORT` variables change the
default; `--model` and `--effort` change it for one session.

## Everyday use

In a session:

| Key | Action |
|---|---|
| Enter | send; while a turn runs, steer it at its next step |
| Tab | queue the draft as a later turn |
| Ctrl-J | new line |
| Esc | interrupt the turn, or deny an approval |
| Up, Down | recall earlier input |
| Ctrl-C | clear the draft; on an empty draft, detach |
| Ctrl-D | on an empty draft, detach; the session keeps running |
| Ctrl-Z | suspend the terminal client |

Commands: `/new`, `/resume [ID]`, `/close`, `/quit`, `/help`.
`/model NAME` and `/effort LEVEL` change settings from the next turn on.
`/goal OBJECTIVE` keeps the session working toward an objective (see
[Goals](#goals)). `/voice` starts a spoken conversation with the session
through the Mac's microphone; the voice delegates work to the session and
speaks its results (see [docs/voice.md](docs/voice.md)).

```sh
ev sessions                # list sessions
ev resume                  # reattach to the latest session here
ev resume 3f2a             # reattach by id prefix
ev close 3f2a              # end a session and stop its processes
ev stop                    # stop the local server
```

`--permissions ask` asks before each command, write, and edit. The
default, `full-access`, does not ask.

## Skills

Skills are reusable instructions in `SKILL.md` files. Put personal skills
under `~/.ev/skills` (`EV_HOME/skills` when set), and project skills under
`.ev/skills` or `skills`. ev also discovers project skills under
`.gx/skills`, `.agents/skills`, `.codex/skills`, `.claude/skills`,
`.opencode/skills`, `.claw/skills`, and `.fx/skills`. It searches the
session directory and its ancestors below the server user's home.
Only the native ev directory is searched for personal skills.

For example, save this as `.ev/skills/review/SKILL.md`:

```markdown
---
name: review
description: Review changed code for correctness and missing tests.
---
Read the diff and its callers. Report concrete defects with file paths
and line numbers. Run the relevant tests before making a claim.
```

Start a new session after adding a skill. The model sees each skill's
name, description, and exact location. It can load the instructions and
relative resources with the read-only `skill` tool. To load a skill
explicitly, name it with `$review`:

```sh
ev ask 'Use $review to check the current diff'
```

YAML metadata is optional; the directory name is the fallback name.
Duplicate names remain separate: use an exact advertised location instead
of `$name` to select one. Malformed files are skipped with a warning in
the session instructions. Files must be regular UTF-8 text of at most
64 KiB. Discovery skips `.git`, `node_modules`, and directories four
levels below each skill root; it does not follow nested directory symlinks.

The catalog is recorded when a session starts. Loaded bodies are recorded
as messages; explicitly named skills stay available through compaction
within that turn. A later turn that names the skill reads its file again.
At most 16 skills and 1 MiB of explicit skill context can load per turn,
including steering input. Skills follow the user's instructions and
permission settings. On another machine, skills load from that server's
filesystem.

## Other machines

With [Tailscale](https://tailscale.com), there is nothing to set up. Use ev
on each machine, or run `ev serve` there to keep a server up; every ev
server is reachable by the other devices of its owner in the tailnet.

```sh
ev machines                    # the machines of your tailnet, and which run ev
ev --remote xps                # a session on xps, in its server's directory
ev --remote xps --cwd ~/src/app
ev sessions                    # sessions on every machine
ev resume 3f2a                 # wherever the session is
```

A server admits a Tailscale device only when it belongs to the same user,
so no token is needed. `"tailscale": false` in `~/.ev/settings.json` turns
this off.

Without Tailscale, serve on an address with a token and add the server on
your machine with the command it prints:

```sh
ev serve --listen 192.168.1.20:7448
ssh host cat ~/.local/state/ev/server-token | ev remote add host --url http://192.168.1.20:7448 --token-stdin
```

Use a private network; the server speaks plain HTTP.

## Subagents

The model can hand a self-contained task to a subagent: a child session on
this machine or on another machine of your tailnet. Ask for it in plain
words, such as "run the tests on xps and gcp-tokyo-01 in parallel". Up to
4 subagents run at once, and the parent waits for their answers.

```sh
ev machines                    # CPUs, load, free memory, and running sessions
ev sessions                    # children show their parent in PARENT
ev resume 9c0d11aa2b3c         # watch or steer a child; its id is in the result
```

Esc in the parent stops its subagents. In ask mode, a child's approvals
appear in the parent, such as
`approve subagent on xps 9c0d11aa2b3c: run make test? [y/N]`. Subagents
cannot start subagents.

## Memory

The model keeps short facts that save work later, with a `memory` tool,
at three levels: the session (it outlives compaction), the project (every
checkout of the repository, on every machine), and the machine
(toolchains, paths, quirks). A pitfall one session solved, such as "tests
need `TZ=UTC`", reaches the next session in that project at its first
turn. ev refuses facts that look like secrets. With the labeling
routine, a consolidation pass tidies the facts: it merges duplicates and
rewrites unclear or contradicted ones, and each such change can be
undone. It only suggests moving a fact to a broader level or forgetting
an obsolete one; accept or reject each suggestion in ev-view, where you
can also add, edit, move, and forget facts. To turn memory off, set
`"memory": false` in `~/.ev/settings.json`, or `EV_MEMORY=off`.

## Routines

The server labels your sessions as they run: a cheap model
(`gpt-6-luna`) reads each session, new or changed, and writes a short
title, a description, a summary, a state (working, waiting, done, or
blocked), and the next step. ev-view shows them in the sidebar and the
inspector. It is at most 60 model calls an hour by default; set
`"routines": {"off": true}` in `~/.ev/settings.json`, or `EV_ROUTINES=off`,
to stop it, and `"model"` or `"budget"` in the same object (or
`EV_ROUTINE_MODEL`) to change it.

Your own routines are prompts that run on a schedule, each as a session
of its own: hourly, daily, on weekdays, weekly, every N minutes (at least
5), or a cron expression. A routine lives on the machine it runs on, in
`$EV_STATE/routines.json`, and runs while that machine runs, whatever
client is open. Create and edit them in ev-view (Routines, then New
routine).

## Goals

A goal keeps a session working toward an objective across turns, until
Jev verifies that it is done or 8 turns pass. A stopped or failed turn,
or a verdict Jev is not sure of, pauses the goal until you resume it.

Jev is an independent completion auditor (from gx, on the Typesafe API)
that judges whether a turn finished its work. It is off by default. To
turn it on, set `"routines": {"jev": {"on": true}}` in
`~/.ev/settings.json`, or `EV_JEV=on`, and keep the key in
`~/.ev/typesafe-auth.json` (`{"key": "..."}`; `"key_file"` in the same
object moves it). Turning routines off also turns Jev off. Jev then
also audits each turn that ends done in a session that is not a
subagent, at most 20 audits an hour by default.

```text
/goal make the flaky TestAttach pass 20 times in a row
/goal pause
/goal resume
/goal clear
```

A server without Jev refuses goals.

## Files

ev keeps its state in `$EV_STATE` (default `~/.local/state/ev`): the local
socket, the server lock and log, the server token, the remotes, one log
per session in `sessions/`, the results of routines in `routines/`, your
routines in `routines.json`, notifications in `notifications.json`, and
the machine and project facts in `memory/`. ev-view keeps its own files
there too: `view-layout.json`, `view-seen.json`, `view-placement.json`,
`view-notifications.json`, and review drafts in `view-reviews/`. ev reads
`~/.ev/settings.json`, `~/.ev/models.json`, `~/.ev/AGENTS.md`, the
`AGENTS.md` files of your projects, and `~/.ev/typesafe-auth.json` when
Jev is on, and never changes them. `$EV_HOME` moves `~/.ev`.

## See every session with ev-view

ev-view shows what your sessions do, on every machine, and lets you take
part in them. It follows the system's light or dark appearance; set
`EV_VIEW_THEME=light` or `EV_VIEW_THEME=dark` to choose one.

### Sidebar

![The sidebar with Projects, Routines, and Cluster, and the hover card of a session](docs/images/ev-view-sidebar.png)

- **Projects**: the checkouts of one repository, on any machine, form
  one project, named by its `origin` remote. Each session is one line:
  a dot, its title, its subagent count, and how long ago it changed.
  Subagent sessions fold under their parent. Closed sessions fold under
  "N archived", and closed projects under "N archived projects".
- **Dots**: blue and breathing when an approval or a question waits,
  blue when a turn finished since you last looked, red when the last
  turn failed or the session is blocked, and a quiet pulse while a turn
  runs. Rows keep their place while the pointer is over the sidebar.
- **Hover cards**: rest the pointer on a session to see its state,
  summary, machine, directory, model, and plan progress, with Open,
  Rename, and Archive (and Stop while a turn runs). When an approval or
  a question waits, answer it in the card. Right-click a session for
  the same actions and Mark as Read or Unread.
- **New session**: under each project. Auto picks an online machine
  with a checkout of the project, and prefers free memory and low load.
  Alt-click or right-click to choose the machine.
- **Routines**: your scheduled prompts, with their next run, Run now,
  on or off, and Edit. New routine opens the editor.
- **Cluster**: each machine with its own sessions. Click a machine for
  its load, memory, background processes, projects, and facts.
- **Width**: drag the sidebar's right edge to resize it, from 200 to 480
  points; a double click sets it back. The sidebar does not hide.
- **Cmd-J** opens the next session that waits on you. With no session
  open, the window offers New session and "N waiting on you".

### Transcript

![A Mermaid sequence diagram drawn natively in an answer](docs/images/ev-view-mermaid.png)

- Answers stream in as the model writes them, as Markdown: headings,
  lists, tables, links, and inline code.
- Mermaid blocks are drawn natively: flowchart, sequence, state, ER, and
  class diagrams. Source switches to the text.
- Turns start folded to one line each, and each run of tool calls to a
  summary such as "7 tool calls, ran 7 commands". Click to open them;
  a turn that starts while you watch opens. Unfold all in the session
  bar opens every turn, and Fold all closes them.
- Tool calls read as short verb lines: commands with exit codes, edits
  with diffs, and test runs with their results ("Ran 42 tests, 1
  failed") for `go test`, `cargo test`, pytest, vitest, jest, and the
  npm, pnpm, yarn, and bun test runners.
- The plan of the session shows its steps as the model marks them done.
- With a goal, a goal line above the transcript shows the objective, the
  turns used, and Jev's verdicts, with Pause, Resume, Edit, and Clear.
  When Jev audits a turn, its verdict shows under the turn; Why shows
  what it read and how sure it was.
- A subagent call opens in place, on whatever machine it runs; Open
  goes to its session.
- Hover a message or an answer to copy it.
- Approvals have Approve and Deny. Questions from the model show as a
  form, one question at a time.

### Timeline

![The timeline over a session that delegated work to three subagents](docs/images/ev-view-timeline.png)

Timeline in the session bar (or `/timeline`) lays the whole session out
in time: turns, model calls, tool calls, and the steps of each subagent
below the call that started it. The header sums the busy time, the model
and tool time, and the tokens. Click a span to zoom into it and jump to
its call. Flame graph adds the same time up by what ran.

### Message box

- Enter sends: into the running turn at its next step, or as a new turn.
  Shift-Enter starts a new line, and Cmd-Enter queues the message for
  the next turn. Esc, or Stop in the session bar, stops the running
  turn; when another client has control, the button reads "Take control
  and stop".
- Type `/` for commands, shown as chips: `/new`, `/model`, `/effort`,
  `/stop`, `/goal`, `/voice`, `/fold`, `/unfold`, `/timeline`, `/close`,
  and `/help`. Up and Down pick one, Enter or Tab runs it. The model and
  the effort also have menus under the box.
- Paste a screenshot or drop image files (PNG, JPEG, GIF, WebP, BMP,
  TIFF) to attach them. They show as small chips; click one to preview
  it.
- When the box is empty, a chip offers the next step from the session's
  label; click it to put the text in the box.
- One client controls a session at a time, and the last to take control
  wins. ev-view takes control only when you ask: when another client has
  it, the button reads "Take control and send", or a second Enter
  confirms. A terminal that loses control says so, and Enter there takes
  it back.

### Voice

`/voice`, Cmd-Shift-V, or View > Start or End Voice starts a spoken
conversation with the open session (see [docs/voice.md](docs/voice.md)).
When another client has control, a second press takes control first,
since the voice sends what you ask as ev-view.

- A bar over the message box shows a small level meter for the
  microphone and the speaker, what the voice does (Connecting,
  Listening, Speaking, Muted), the machine when the session runs on
  another one, and Mute and End. `/voice mute`, `/voice unmute`, and
  `/voice off` do the same from the box.
- The transcript shows what is said as it is said: your words as a
  light bubble with a microphone, the voice's as quiet text. Work the
  voice hands to the session shows as its prompt, marked "From voice"
  with how far it is: Sent, Accepted, Running, Done, or Failed.
- The sidebar marks the session the voice is on with a microphone, and
  the inspector's Session section shows "Voice live" with Mute and End.
- When voice cannot start or stops, such as without microphone access
  or a ChatGPT subscription login, the bar says why, with Retry.

### Changes and reviews

![The Changes tab with a diff and a draft review comment](docs/images/ev-view-changes.png)

- **Changes** (Cmd-Shift-C) lists the files changed by the session and
  its subagents, by machine and directory, with each file's net diff
  (Net) or the individual edits (Steps). j and k, or Up and Down, move
  between files, Enter switches Net and Steps, and Esc goes back.
- **Reviews**: hover a diff line, a tool call, an answer, or a plan step
  and click the comment button to add an anchored comment. Comments
  collect in a draft; "N comments, Send review" sends them, with what
  you type as the summary, as one message to the session.

### Inspector

The inspector on the right reads top to bottom:

- **Description**: what the session is for. Click to edit it; Reset to
  auto restores the generated one. Click the title in the session bar to
  rename the session.
- **Session**: the state first (such as "Idle since 12:32"), then the
  machine, the directory, the model, the effort, and the permissions.
- **Plan**, **Summary** (with the next step), and **Memory** (the facts
  this session used or added; Remember something adds one).
- **Activity** (time split between the model and tools), **Linked
  sessions**, **Tools**, and **Files**. The last three start folded;
  click a heading to fold or open any section.

Drag its left edge to resize it; drag it narrow to hide it. The panel
button at the end of the session bar, Cmd-Shift-I, and View > Toggle
Inspector show or hide it. ev-view keeps the widths of the inspector and
the sidebar, and whether the inspector shows, in
`$EV_STATE/view-layout.json`.

### Notifications

- The bell at the top of the sidebar opens the notification center:
  approvals, questions, failed turns, finished turns you did not watch,
  finished subagents, machines that go offline or come back, routine
  runs, goals, Jev verdicts, and memory suggestions. Each has its
  actions, such as Approve, Deny, Retry, or Continue. Opening one
  opens its session; Mark all read clears the count.
- Toasts show at the bottom right while the window is open, and stay
  while the pointer rests on them. Important ones with actions stay
  until you act or close them.
- Turn on macOS notifications in the notification center to get a banner
  for important ones while ev-view is in the background. A banner only
  tells you; clicking it does not open the session.

### Install and run

ev-view is written in Rust with [GPUI](https://www.gpui.rs), the UI
framework of the Zed editor. Install Rust with [rustup](https://rustup.rs)
and put `~/.cargo/bin` on your `PATH`; `view/rust-toolchain.toml` pins the
version, and rustup installs it on first use. On macOS, rendering uses
Metal; full Xcode is not needed.

On Ubuntu/Debian, install the C/C++ build tools and X11/keyboard development
libraries before building:

```sh
sudo apt-get install build-essential pkg-config libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

The development packages provide the libraries needed at link time; errors
such as `unable to find library -lxcb`, `-lxkbcommon`, or `-lxkbcommon-x11`
mean they are missing. These prerequisites apply to `make view`,
`make view-run`, and `make view-install`.

```sh
make install view-install  # install ev, then build and install ev-view
ev view                    # open the window
ev view open 3f2a          # start on a session (id prefix)
ev view sessions           # list sessions of every machine
ev view dump --live 3f2a   # print a session as text
```

`ev view` starts the local server when none runs, then opens ev-view
detached from the terminal. The local server lists the machines of your
tailnet, and each machine's server answers for its own sessions.

### Keys

| Key | Action |
|---|---|
| Cmd-J | open the next session that waits on you (Go menu) |
| Cmd-Shift-C | show or hide Changes |
| Cmd-Shift-I | show or hide the inspector (View menu) |
| Cmd-Shift-V | start or end voice on the open session (View menu) |
| Enter | send, or run the highlighted command |
| Shift-Enter | new line |
| Cmd-Enter | queue for the next turn; in a comment, add it |
| Esc | stop the running turn; in a command, a comment, or an edit, cancel |
| Tab | run the highlighted command, like Enter |
| j, k | next and previous file in Changes |
| Cmd-Q | quit |

## Development

```sh
make test        # go test -race ./...
make check       # go vet and golangci-lint
make view-test   # ev-view tests
make view-check  # rustfmt and clippy, with warnings as errors
make view-perf   # ev-view frame times against view/perf-baseline.json
make view        # build view/target/release/ev-view
make view-run    # build and open ev-view from the checkout
```

`make view-perf` draws real views in a hidden window and fails when a
case's p95 is 30% slower than `view/perf-baseline.json` or over its
budget. Run it after each change under `view/`.

ev-view lives in `view/`, a Cargo workspace beside the Go module:

```
view/crates/
  ev-protocol/   event types, the fold, and the transcript model; no I/O
  ev-client/     a blocking HTTP/1.1 client with the standard library:
                 session lists, machine discovery, and the live follow
  ev-mermaid/    Mermaid diagrams, parsed and laid out into a plain scene
  ev-view/       the GPUI app: window, sidebar, transcript, timeline,
                 inspector, Markdown, and the debug commands
```

ev-view folds the event stream with the same rules as `internal/event`.
Following a session loads it into its server's memory, and loading a log
that a crash left open appends recovery events, so following a session
is not read-only. ev-view follows the selected session and relevant
subagent sessions: running or expanded calls, children
shown in the timeline, and all children when Changes is open. The sidebar
uses `GET /v1/sessions` rather than following every session. Each request
or stream runs on a thread of its own and reports to the window over a
channel, which applies a batch per redraw.

ev-view bundles IBM Plex Sans and IBM Plex Mono under the SIL Open Font
License 1.1 (`view/crates/ev-view/assets/fonts/OFL.txt`).
