# Contributing

## Checks

```sh
make fmt check test
make view-check view-test   # after changes under view/
make view-perf              # after changes to the timeline: prints and checks timings
```

Commit subjects are lowercase `area: summary`, at most 50 characters; wrap
bodies at 72.

## Machines

The machines are in the Tailscale network and run `ev serve` in the tmux
session `ev`; each finds the others by name (`ev machines`).

| Machine | Tailscale | Access | Checkout | Server directory |
|---|---|---|---|---|
| `ciros-macbook-air` (macOS, arm64) | 100.109.2.81 | local | your checkout | `~/workspace/cirocosta` |
| `xps` (Linux, x86_64, 16 CPUs) | 100.70.24.49 | `ssh cirocosta@xps` | `~/dev/claude/ev` | `~/dev` |
| `gcp-tokyo-01` (Linux, arm64, 1 CPU, 2 GB) | 100.89.193.87 | `ssh tokyo` | none | `~` |

To restart a server after `make install`:

```sh
tmux send-keys -t ev C-c && tmux send-keys -t ev 'ev serve' Enter
```

On xps, Go is in `/usr/local/go/bin` and `ev` in `~/go/bin`; SSH commands
do not load `~/.bashrc`, so use full paths. Lint there does not support
this Go version: run `make check` on the Mac. Do not touch other checkouts
in `~/dev`.

Tokyo has no Go. Build there from the Mac and copy the binary, which its
login shells find in `~/.local/bin`:

```sh
GOOS=linux GOARCH=arm64 go build -trimpath -ldflags "-X main.version=$(git describe --always)" -o /tmp/ev ./cmd/ev
scp /tmp/ev tokyo:.local/bin/ev
```

## ev-view

Install Rust with [rustup](https://rustup.rs) and add
`. "$HOME/.cargo/env"` to your shell profile; `make` needs `cargo` on
`PATH`. Run `make install view-install` in that order, so `ev-view` lands
beside `ev`. The first release build takes a few minutes.

## Experiments

Leave the shared servers alone. Use your own state, without Tailscale:

```sh
EV_STATE=/tmp/ev-test ev serve --tailscale=false
EV_STATE=/tmp/ev-test ev stop && rm -rf /tmp/ev-test
```

`ev view` starts the local server itself; to keep that one off the
tailnet, give it settings of its own:

```sh
mkdir -p /tmp/ev-test/home && echo '{"tailscale": false}' > /tmp/ev-test/home/settings.json
EV_STATE=/tmp/ev-test EV_HOME=/tmp/ev-test/home ev view
```

Keep `EV_STATE` short: macOS limits socket paths to about 104 bytes.

Name temporary tmux sessions `ev-test-*`. Over SSH, use bracket patterns
such as `pkill -f "[e]v serve"`, so that the pattern does not match the
SSH shell itself.
