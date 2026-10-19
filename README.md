# ev

ev is a coding agent for the terminal. Its sessions live on a server: the
terminal is always a client. On your machine the server starts on demand.
On another machine, run `ev serve` for Tailscale, or `ev serve --listen ADDR` for
token-authenticated access, and connect to it with
`--remote`. The same session can be left, resumed, watched from a second
terminal, and continued after a network drop or a server restart.

Because every session is a log on a server, other clients can show it
too. ev-view is a native macOS app that shows the sessions of all your
machines side by side: it follows a session live, shows where each turn
spent its time, and links the subagent sessions that one session starts on
other machines.

![ev-view: a session with its timeline, transcript, and details](docs/images/ev-view-transcript.png)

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

```sh
ev sessions                # list sessions
ev resume                  # reattach to the latest session here
ev resume 3f2a             # reattach by id prefix
ev close 3f2a              # end a session and stop its processes
ev stop                    # stop the local server
```

`--permissions ask` asks before each command, write, and edit. The
default, `full-access`, does not ask.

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
turn. ev refuses facts that look like secrets. To turn memory off, set
`"memory": false` in `~/.ev/settings.json`, or `EV_MEMORY=off`.

## Routines

The server labels your sessions as they run: a cheap model
(`gpt-6-luna`) reads each session, new or changed, and writes a short title,
a summary, a state (working, waiting, done, or blocked), and what is
left. ev-view shows them in the sidebar and the session's details. It is
at most 60 model calls an hour by default; set `"routines": {"off":
true}` in `~/.ev/settings.json`, or `EV_ROUTINES=off`, to stop it, and
`"model"` or `"budget"` in the same object to change it.

## Files

ev keeps its state in `$EV_STATE` (default `~/.local/state/ev`): the local
socket, the server lock and log, the server token, the remotes, one log
per session in `sessions/`, the results of routines in `routines/`, and the
machine and project facts in `memory/`. It reads `~/.ev/settings.json`,
`~/.ev/models.json`, `~/.ev/AGENTS.md`, and the `AGENTS.md` files of your
projects, and never changes them. `$EV_HOME` moves `~/.ev`.

## See every session with ev-view

ev-view shows what your sessions do, on every machine, without a terminal
attached, and lets you take part in them.

- **Transcript**: the sessions of each machine on the left, grouped
  by directory, with subagent sessions under their parent. The selected
  session follows new events live: Markdown answers, tool calls with their
  results, shell exit codes, edit diffs, and approvals. Turns start
  folded to one line each, and each run of tool calls to a summary such
  as "27 tool calls: ran 25 commands, changed 1 file"; click to open
  them. A turn that starts while you watch opens.
  Click a subagent call to open its session, on whatever machine it runs.
- **Timeline**: above the transcript, one turn laid out in time, with a
  lane for the model, one for local tools, and one per machine that ran a
  subagent. Click a bar to jump to its call.
- **Changes**: files changed by the session and its subagents, with each
  file's net diff or the individual edit steps.
- **Reviews**: hover over transcript items or diff lines to add anchored
  comments. Collect comments in a draft, then use **Send review** to send
  them together with your summary as session input.
- **Details**: the session's model, status, time split between model and
  tools, linked sessions, tool counts, and the files it read or changed.
- **Message box**: under the transcript. Enter sends: into the running turn
  at its next step, or as a new turn. Shift-Enter starts a new line, and
  Cmd-Enter queues the message for the next turn. Stop (or Esc in the box)
  stops the running turn, and a waiting approval has Approve and Deny.

  One client controls a session at a time, and the last to take control
  wins. ev-view takes control only when you ask: when another client has
  it, the button reads "Take control and send", or a second Enter confirms.
  A terminal that loses control says so, and Enter there takes it back.
ev-view is written in Rust with [GPUI](https://www.gpui.rs), the UI
framework of the Zed editor, which draws on the GPU through Metal. Install
Rust with [rustup](https://rustup.rs) and put `~/.cargo/bin` on your
`PATH`; `view/rust-toolchain.toml` pins the version, and rustup installs it
on first use. Full Xcode is not needed.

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
The sidebar lists projects first: the checkouts of one repository, on
any machine, form one project, named by their `origin` remote. Below the
projects, the cluster lists each machine with its own sessions.

ev-view follows the system's light or dark appearance. Set
`EV_VIEW_THEME=light` or `EV_VIEW_THEME=dark` to choose one.

## Development

```sh
make test        # go test -race ./...
make check       # go vet and golangci-lint
make view-test   # ev-view tests
make view-check  # rustfmt and clippy, with warnings as errors
make view        # build view/target/release/ev-view
make view-run    # build and open ev-view from the checkout
```

ev-view lives in `view/`, a Cargo workspace beside the Go module:

```
view/crates/
  ev-protocol/   event types, the fold, and the transcript model; no I/O
  ev-client/     a blocking HTTP/1.1 client with the standard library:
                 session lists, machine discovery, and the live follow
  ev-view/       the GPUI app: window, transcript, timeline, details,
                 Markdown, and the debug commands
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
