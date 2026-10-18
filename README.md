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

## Remote sessions

On the server machine:

```sh
cd ~/src && ev serve --listen 192.168.1.20:7448
```

It prints the command to run on your machine, for example:

```sh
ssh xps cat ~/.local/state/ev/server-token | ev remote add xps --url http://192.168.1.20:7448 --token-stdin
ev --remote xps                          # session in the server's directory
ev --remote xps --cwd /home/me/src/app   # session in another directory
ev sessions --remote xps
ev resume --remote xps 3f2a
```

Use a private network, such as your LAN or Tailscale; the server speaks
plain HTTP with a bearer token.

## Files

ev keeps its state in `$EV_STATE` (default `~/.local/state/ev`): the local
socket, the server lock and log, the server token, the remotes, and one
log per session in `sessions/`. It reads `~/.ev/settings.json`,
`~/.ev/models.json`, `~/.ev/AGENTS.md`, and the `AGENTS.md` files of your
projects, and never changes them. `$EV_HOME` moves `~/.ev`.

## Development

```sh
make test     # go test -race ./...
make check    # go vet and golangci-lint
```
