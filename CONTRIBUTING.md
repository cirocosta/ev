# Contributing

## Checks

```sh
make fmt check test
```

Commit subjects are lowercase `area: summary`, at most 50 characters; wrap
bodies at 72.

## Machines

Both machines are in the Tailscale network and run `ev serve` in the tmux
session `ev`; each finds the other by name (`ev machines`).

| Machine | Tailscale | Access | Checkout | Server directory |
|---|---|---|---|---|
| `ciros-macbook-air` (macOS, arm64) | 100.109.2.81 | local | your checkout | `~/workspace/cirocosta` |
| `xps` (Linux, x86_64, 16 CPUs) | 100.70.24.49 | `ssh cirocosta@xps` | `~/dev/claude/ev` | `~/dev` |

To restart a server after `make install`:

```sh
tmux send-keys -t ev C-c && tmux send-keys -t ev 'ev serve' Enter
```

On xps, Go is in `/usr/local/go/bin` and `ev` in `~/go/bin`; SSH commands
do not load `~/.bashrc`, so use full paths. Lint there does not support
this Go version: run `make check` on the Mac. Do not touch other checkouts
in `~/dev`.

## Experiments

Leave the shared servers alone. Use your own state, without Tailscale:

```sh
EV_STATE=/tmp/ev-test ev serve --tailscale=false
EV_STATE=/tmp/ev-test ev stop && rm -rf /tmp/ev-test
```

Name temporary tmux sessions `ev-test-*`. Over SSH, use bracket patterns
such as `pkill -f "[e]v serve"`, so that the pattern does not match the
SSH shell itself.
