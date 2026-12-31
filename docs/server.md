# Run the local server

One server owns a state directory. It runs the models, tools and
background work for every client connected to it. Use the
[test server](quickstart.md#start-a-test-server) for these examples.
The shell commands use `jq` and curl with Unix socket support.

## Check before connecting

Use this checkout's CLI. If you have an older build, look for `status`
in `ev --help` first. Some old builds treat unknown words as prompts.

```sh
ev version
ev status
```

`ev version` prints the CLI build. `ev status` reads the local socket
once. It never starts or replaces the server. The first line gives
the server build and API. The `work` line gives the provider, model
and effort for new sessions. A dash marks an empty value.

Check the exit code before reading JSON.

```sh
code=0
state=$(ev status --json) || code=$?
case "$code" in
    0) printf '%s\n' "$state" | jq '{build, api, defaults}' ;;
    1) printf '%s\n' 'No local listener' ;;
    *) printf 'Cannot use this server (exit %s)\n' "$code" >&2 ;;
esac
```

| Exit | Meaning |
| --- | --- |
| 0 | The server returned compatible information. This does not test a model login. |
| 1 | No listener. JSON has `running:false`. |
| 2 | Invalid arguments. |
| 3 | Check failed. Read stderr. For a version mismatch compare `api` with `client_api`. |

A server with broken provider settings can report `running:true` and
`reason:"provider_settings"` with exit 3. Other errors can leave stdout
empty. If the check fails, investigate before starting anything else.

To see where a turn spends time, run [`ev top --once`](performance.md#watch-a-live-turn).
This can start a local server if none is listening.

## Select state and settings

| Variable | Default | Contents |
| --- | --- | --- |
| `EV_STATE` | `~/.local/state/ev` | `ev.sock`, session journals, workspaces, tokens, logs and remote profiles |
| `EV_HOME` | `~/.ev` | Network settings, provider connections and credentials |
| `CODEX_HOME` | `~/.codex` | Codex configuration and login |

Use short absolute paths. The CLI resolves relative values in the
calling process's directory. Keep state and settings private. A fresh
`EV_STATE` alone still shares your model configuration.

Most commands that need a local server start one if absent.
The new process inherits the caller's directory and environment.
Look in `$EV_STATE/server.log` for startup errors. To run in the
foreground instead, start with a stopped test server.

```sh
ev serve --tailscale=false
```

Leave this terminal open. In a second terminal, export the same
paths and use the same build. `ev serve` sends diagnostics to stderr.
An attempt to serve the same state twice fails.

`$EV_HOME/settings.json` can set `tailscale`, `tailscale_announce` and
`mdns`. Use JSON booleans. Flags take precedence. A missing or invalid
file can leave Tailscale enabled. Pass `--tailscale=false` explicitly
to keep a foreground test off the tailnet. For background starts,
set `"tailscale":false` in the file. See
[remote sessions](remote.md) before adding a TCP listener.

## Find a model

List the server's choices. A connection has an ID, a set of models
and supported efforts. A model can specify its own efforts.

```sh
socket=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
ev_server_get() {
    curl -fsS --unix-socket "$socket" -H 'X-Ev-Client: server-guide' \
        "http://localhost/v1/$1"
}
ev_server_get models | jq -r '
    .providers[] as $p | $p.models[] as $m |
    [$p.name, $m, (($p.model_efforts[$m] // $p.efforts) | join(" "))] |
    @tsv'
```

Each row suggests a `--provider`, a `--model` and values for `--effort`.
Pick one effort. Claude Code also accepts versioned model IDs outside
the built-in list. For example, with a [Claude login](quickstart.md#pick-a-model)
and access to Fable, run a short turn. This can incur charges.

```sh
ev ask --provider claude --model claude-fable-5-2 --effort high \
    'Reply with the word ready. Use no tools.'
```

Inside a terminal session, use `/provider`, `/model` and `/effort`
to inspect the current choices. Pass a value to change one. These
changes persist. Check the [session settings](sessions.md#find-a-conversation)
before submitting another turn.

## Change the defaults

To compare saved settings with the server's active configuration,
use the `ev_server_get` function above.

```sh
ev_server_get providers/settings |
    jq '{saved: .config.defaults.work, effective: .effective.work, overrides}'
```

With [Desk](desk.md#open-and-create-sessions) installed, use
`ev view settings` to edit saved defaults. The server reads
`$EV_HOME/providers.json`. Keep the file private to the server account
(mode `0600`). Environment overrides take precedence over saved values.

* `EV_PROVIDER` selects a connection by ID. Changing it can change
  which model the server selects.
* `EV_MODEL` sets the model. Use an exact ID.
* `EV_EFFORT` sets the effort. Choose a value supported by the model.
* `EV_ROUTINES=off` disables the background and decision assignments.

The server takes these variables at **startup**. Setting one on a
later client leaves the running server unchanged. For one session,
pass the three selection flags to `ev ask`. To change the test server's
defaults, restart from a shell with the desired environment.

Existing sessions keep their provider, model and effort. The journal
does not store the session environment. After a restart, tools and
Claude Code in a reloaded session use the new server's environment.

## Restart or stop

Check local work first. This listing can start an absent server.

```sh
ev sessions --remote local --json | jq '
    .[] | select(.turn != "" or .status == "running" or
                 .status == "question" or .queued > 0 or .shells > 0) |
    {id, status, turn, queued, shells}'
```

* `ev restart` starts a fresh background server. It refuses to replace
  one with active turns, running shells or a blocking question.
  It starts with this shell's environment and **drops the previous
  serve flags**, including `--listen` and `--tailscale=false`.
* `ev stop` and `ev restart --force` can interrupt work for **all
  clients**. Use `ev interrupt ID` for one running turn.
* To stop the test server, run `ev stop`. Confirm with `ev status`.
  The journals remain on disk.

Commands such as `ev ask` and `ev machines` can replace an idle,
compatible server from a different build. A CLI build marked
`-dirty` skips this automatic replacement. `ev sessions` keeps an
existing compatible server. Replacement starts a background server
with the caller's environment. To restore a TCP listener, stop that
server and repeat the original `ev serve` command.

Concurrent commands share a launch lock. Each command that needs to
start or replace a server checks again after taking the lock. If a
command waits 35 seconds for the lock, it exits without changing the
server. Use `ev status` to check the running build before retrying.

## Check unfinished work

After a restart, the first listing can still show a cached count.
The server reconciles unfinished work as sessions load. A running
turn can end as interrupted. A queued prompt can be discarded before
it starts. A session still preparing its first turn can keep its queue.

Use your saved IDs to check [the turn](scripting.md#start-work-and-wait)
and [each submitted input](scripting.md#find-the-turn-that-took-an-input).
For a command that changed files, check the files before retrying.
The server can lose track of a process before it learns its exit code.

## Repair a bad configuration

If startup reports an unsupported effort, check `EV_EFFORT` and the
selected model. Also check the connection ID and model spelling.
After repairing `providers.json`, try `ev status` again. To correct
an environment override, change it in your shell and run `ev restart`.

With an older server, `ev stop` can fail at the initial information
check before it sends the shutdown request. Repair the file first.
If a bad environment override still prevents a stop, confirm the
socket and check for active work before using the local
[shutdown route](http-api-routes.md#server).

[Documentation](README.md)
