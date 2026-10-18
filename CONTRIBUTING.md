# Contributing

## Checks

```sh
make fmt check test
```

Commit subjects are lowercase `area: summary`, at most 50 characters; wrap
bodies at 72.

## Machines

Both machines are in the Tailscale network and run an ev server in the
tmux session `ev`, on port 7448 of their Tailscale address.

| Machine | Tailscale | Access | Checkout | Server directory |
|---|---|---|---|---|
| `mac` (macOS, arm64) | 100.109.2.81 | local | your checkout | `~/workspace/cirocosta` |
| `xps` (Linux, x86_64, 16 CPUs) | 100.70.24.49 | `ssh cirocosta@xps` | `~/dev/claude/ev` | `~/dev` |

Each knows the other as a remote: `ev --remote xps` from the Mac,
`ev --remote mac` from xps.

To restart a server after `make install`, in its tmux session:

```sh
tmux send-keys -t ev C-c
tmux send-keys -t ev 'ev serve --listen <tailscale-ip>:7448' Enter
```

On xps, Go is in `/usr/local/go/bin` and `ev` in `~/go/bin`; SSH commands
do not load `~/.bashrc`, so use full paths. Lint there does not support
this Go version: run `make check` on the Mac. Do not touch other checkouts
in `~/dev`.

## Experiments

Leave the shared servers alone. Use your own state and port:

```sh
EV_STATE=/tmp/ev-test ev serve --listen 127.0.0.1:7449
EV_STATE=/tmp/ev-test ev stop && rm -rf /tmp/ev-test
```

Name temporary tmux sessions `ev-test-*`. Over SSH, use bracket patterns
such as `pkill -f "[e]v serve"`, so that the pattern does not match the
SSH shell itself.
