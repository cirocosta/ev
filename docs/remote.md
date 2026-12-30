# Run work on another server

A remote session runs on the server you select. Use an absolute
`--cwd` on that machine. The model, tools, logins and working files
must be available there. The CLI sends the prompt and settings.
It does not copy your shell environment or local directory.

Both servers must speak [API 13](http-api.md#check-the-server).
If the versions differ, update the older installation before you retry.

## Select a machine

```sh
ev machines
ev remote list
```

`ev machines` refreshes discovery. It can start the local server or
replace an idle one. `ev remote list` shows saved endpoints.
An asterisk marks the default profile.

| Selector | Destination |
| --- | --- |
| `--remote local` | Local socket |
| `--remote NAME` | Saved profile first, then a machine name or its first DNS label |
| `--remote default` | Default saved profile |
| No selector on a new session | Local server |

A saved profile does not make every command remote. A bare session
ID can match locally or on a discovered machine. For a saved endpoint,
keep `--remote NAME` on each command.

```text
ev ask --remote build --cwd /srv/src/project 'Which tests cover the parser?'
ev sessions --remote build --last 5
ev resume --remote build --observe ID
ev show --remote build --answer ID
```

Omit `--cwd` on a new remote ask to use the working directory of
`ev serve`. On a remote, `ev show`, `ev wait`, `ev ask --id`, `ev steer`
and `ev interrupt` can resolve `last` to an open top-level session
in **any** directory. Use full IDs for scripts.

## Try a remote on one machine

Run the following as a shell script with the [development build](quickstart.md)
on `PATH`, a configured model and `jq`. This starts a second daemon
on loopback. It keeps the listener, client configuration and workspace
apart from an existing installation. Change the port if it is in use.
The test shares your model logins. If needed, add the provider flags
from [Pick a model](quickstart.md#pick-a-model) to `ev ask`.

```sh
#!/bin/sh
set -eu
umask 077
lab=$(mktemp -d /tmp/ev-remote.XXXXXX)
addr=127.0.0.1:17329
server="$lab/server"
export EV_STATE="$lab/client" EV_HOME="$lab/client-home"
export XDG_CONFIG_HOME="$lab/config" GIT_CONFIG_GLOBAL=/dev/null
mkdir "$lab/work" "$lab/server-home" "$EV_HOME"
printf 'blue\n' > "$lab/work/color"

# Use loopback. Disable the tailnet listener and LAN discovery.
EV_STATE="$server" EV_HOME="$lab/server-home" \
    ev serve --listen "$addr" --tailscale=false --mdns=false &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" || true' EXIT

# Wait for this server before saving its address.
n=0
until [ -S "$server/ev.sock" ] && [ -s "$server/server-token" ]; do
    kill -0 "$pid" || exit 1
    n=$((n + 1))
    [ "$n" -lt 100 ] || exit 1
    sleep 0.1
done

ev remote add lab --url "http://$addr" --token-stdin < "$server/server-token"
ev remote list
ev sessions --remote lab --json

ev ask --remote lab --cwd "$lab/work" --detach --json \
    'Read color. Name it in French. Do not edit.' > "$lab/request"
sid=$(jq -er .session "$lab/request")
turn=$(jq -er .turn "$lab/request")
ev wait --remote lab --turn "$turn" --timeout 90 "$sid"
ev show --remote lab --transcript --last 1 "$sid"

ev close --remote lab "$sid"
ev show --remote lab --answer "$sid"
cat "$lab/work/color"
ev remote remove lab
printf 'Test files remain in %s\n' "$lab"
```

Expect `bleu` in the answer and `blue` in the file. The script stops
the server on exit. The journal, working directory and private server
token remain under `$lab`. A timeout stops the wait. In this example,
exiting the script also stops the disposable server.

## Configure a persistent connection

The Unix socket is local. By default, the server also tries to listen
on Tailscale, even without `--listen`. An explicit `--listen IP:PORT`
adds a plain HTTP listener. The server advertises non-loopback addresses
over mDNS by default. To disable both defaults across restarts, set
`"tailscale": false` and `"mdns": false` in `$EV_HOME/settings.json`.

Keep plain HTTP on loopback or use a protected connection. A bearer
token grants access to a server that can run commands as its account.
Keep the token out of command arguments, terminal output and logs.

For a server already reachable through a trusted connection, put its
HTTP or HTTPS origin in `url`. Omit credentials, paths, queries and
fragments. Put the path to a private copy of its token in `token_file`.

```text
ev remote add build --url "$url" --token-stdin --default < "$token_file"
ev sessions --remote build --json
ev sessions --remote default --last 3
ev remote remove build
```

* The server reads or creates `$EV_STATE/server-token` for the listener.
  The client saves profiles and plaintext tokens in its own
  `$EV_STATE/remotes.json`. Both files are created with mode `0600`.
  Check the permissions if you supply an existing token file.
  The default state directory is `~/.local/state/ev`.
* Adding a profile sets the default if none exists. Use `--default`
  to change it. Removing the default clears that selection. Removing
  any profile leaves the server, token and sessions in place.
* Keep the launch command for a custom listener. `ev restart` starts
  a new `ev serve` without the old flags. A different client build
  can also replace an idle local daemon.
* To stop a server, run `ev stop` on its host with its own `EV_STATE`.
  Shutdown requires the local socket. It affects all clients.
* If a connection fails, check the address and API versions. A dropped
  connection can leave work running. Check the original session before
  sending another prompt.

For an iPhone, see [Pair a phone](ios.md#pair-a-phone). For access by listener, see
[HTTP API](http-api.md#check-the-server). Check [workspace rules](workspaces.md)
before closing a remote session that owns a volume.

[Sessions](sessions.md) | [Documentation](README.md)
