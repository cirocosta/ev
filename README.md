# gx

gx is a coding agent for the terminal. Its sessions live on a server: the
terminal is always a client. On your machine the server starts on demand.
On another machine, run `gx serve --listen` and connect to it with
`--remote`. The same session can be left, resumed, watched from a second
terminal, and continued after a network drop or a server restart.

This branch (`remote-first`) is a clean-slate rewrite built around that
idea. See [docs/design.md](docs/design.md) for how it works.

## Get started

gx uses your Codex credentials. Log in once with the Codex CLI
(`codex login`); gx reads `~/.codex/auth.json` and never writes it. A
token that an earlier gx saved in `~/.gx/codex-auth.json` is used first.

```sh
make build
bin/gx                     # start a session in the current directory
bin/gx "fix the tests"     # start one with a first prompt
bin/gx ask "what does this repo do?"   # one turn, answer on stdout
```

The default model is `gpt-6.1-sol` with `low` effort. `~/.gx/settings.json`
(`model`, `effort`) and the `GX_MODEL` and `GX_EFFORT` variables change the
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
gx sessions                # list sessions
gx resume                  # reattach to the latest session here
gx resume 3f2a             # reattach by id prefix
gx close 3f2a              # end a session and stop its processes
gx stop                    # stop the local server
```

`--permissions ask` asks before each command, write, and edit. The
default, `full-access`, does not ask.

## Remote sessions

On the server machine:

```sh
cd ~/src && gx serve --listen 192.168.1.20:7448
```

It prints the command to run on your machine, for example:

```sh
ssh xps cat ~/.local/state/gx/server-token | gx remote add xps --url http://192.168.1.20:7448 --token-stdin
gx --remote xps                          # session in the server's directory
gx --remote xps --cwd /home/me/src/app   # session in another directory
gx sessions --remote xps
gx resume --remote xps 3f2a
```

Use a private network, such as your LAN or Tailscale; the server speaks
plain HTTP with a bearer token.

## Files

gx keeps its state in `$GX_STATE` (default `~/.local/state/gx`): the local
socket, the server lock and log, the server token, the remotes, and one
log per session in `sessions/`. It reads `~/.gx/settings.json`,
`~/.gx/models.json`, and `AGENTS.md` files, and never changes them.

## Development

```sh
make test     # go test -race ./...
make check    # go vet and golangci-lint
```
