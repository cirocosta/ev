# ev

ev is a coding agent for the terminal. Its sessions live on a server: the
terminal is always a client. On your machine the server starts on demand.
On another machine, run `ev serve --listen` and connect to it with
`--remote`. The same session can be left, resumed, watched from a second
terminal, and continued after a network drop or a server restart.

ev began as a clean-slate rewrite of
[gx](https://github.com/cirocosta/gx) built around that idea. See
[docs/design.md](docs/design.md) for how it works.

## Get started

ev uses your Codex credentials. Log in once with the Codex CLI
(`codex login`); ev reads `~/.codex/auth.json` and never writes it. A
token saved in `~/.ev/codex-auth.json` is used first; ev keeps that one
fresh.

```sh
make build
bin/ev                     # start a session in the current directory
bin/ev "fix the tests"     # start one with a first prompt
bin/ev ask "what does this repo do?"   # one turn, answer on stdout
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
| Ctrl-D | detach; the session keeps running |
| Ctrl-Z | suspend the terminal client |

Commands: `/new`, `/resume [ID]`, `/close`, `/quit`, `/help`.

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

## Files

ev keeps its state in `$EV_STATE` (default `~/.local/state/ev`): the local
socket, the server lock and log, the server token, the remotes, and one
log per session in `sessions/`. It reads `~/.ev/settings.json`,
`~/.ev/models.json`, `~/.ev/AGENTS.md`, and the `AGENTS.md` files of your
projects, and never changes them. `$EV_HOME` moves `~/.ev`.

## Viewer

`view/` holds ev-view, a native macOS app that shows the sessions of every
machine, follows one live, and draws subagent sessions across machines.
It only reads. See [view/README.md](view/README.md); `make view-run`
builds and opens it.

## Development

```sh
make test     # go test -race ./...
make check    # go vet and golangci-lint
```
