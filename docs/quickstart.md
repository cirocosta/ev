# Run a first session

Use a directory you trust. The model can run commands and change files
with the server account's permissions. Separate ev state keeps a test
build away from your usual sessions. It does not restrict tool access.

## Start a test server

After the [local build](../README.md#build-locally), start a new shell
at the repository root. Give the server a short socket path and private
settings before putting the development build on your path. The Git
and XDG settings keep the server's [scratch ignore rule](../CONTRIBUTING.md#scratch-files-and-git-ignore)
out of your usual Git configuration. They apply to this shell and its
children. If you use OpenRouter, set `OPENROUTER_API_KEY` now.

```sh
dev=$(mktemp -d /tmp/ev-dev.XXXXXX) || exit 1
export EV_STATE="$dev/state" EV_HOME="$dev/home"
export XDG_CONFIG_HOME="$dev/config" GIT_CONFIG_GLOBAL=/dev/null
export PATH="$PWD/target/debug:$PATH"
mkdir -m 700 "$EV_HOME"
(umask 077 && printf '%s\n' '{"tailscale":false}' > "$EV_HOME/settings.json")
ev sessions --json
```

The first client starts the server in the background. A new server
prints `[]`. Check `ev status` for the server build and work defaults.
To inspect startup, run `ev serve --tailscale=false` in the foreground
instead of the last command. Use the same variables and build in any
other terminal.

## Pick a model

Configure the account **on the server**. A model call can incur charges.
The test above can use existing logins. For suggested model IDs and
efforts, [read the catalog](server.md#find-a-model).

* **Codex** is the default. Run `codex login` if needed. ev reads
  `$CODEX_HOME/auth.json`, normally `~/.codex/auth.json`.
* **Claude Code** runs in the session environment. When you create a
  local session, the CLI sends your shell environment, including `PATH`,
  to the server. Run `claude auth status` in the test shell and
  `claude auth login` if needed. Use an exact model ID you can access
  and an explicit effort.
* **OpenRouter** reads `OPENROUTER_API_KEY` from the server environment.
  Set it before starting the server. Use `--provider openrouter`.

## Ask, read and continue

Run **one** of these from the ev checkout. The current directory is the
working directory for a new local session.

```sh
ev ask 'Which Rust edition does Cargo.toml specify? Read only that file.'
```

```sh
ev ask --provider claude --model claude-fable-5-2 --effort high \
    'Which Rust edition does Cargo.toml specify? Read only that file.'
```

Look for `2024` in the answer. The session is still there after
`ev ask` exits. Inspect it, then submit a second turn.

```sh
ev sessions --json last
ev show --answer last
ev ask --id last 'Which crates are the default members? Use the same file.'
ev show --transcript --last 2 last
```

Here `last` selects the most recently updated open top-level session
in this directory. It skips assistants. Other clients can change which
session that is. In [scripts](scripting.md), keep the returned
session and turn IDs.

For an [interactive session](sessions.md), run `ev` in a terminal. Use `ev resume last`
to return, or `ev resume --observe last` to follow without taking control.
For one conversation you can reach from any directory, use
[the default assistant](assistants.md).
Read [Workspaces](workspaces.md) before trying `--input`. Closing a
session that owns its workspace deletes the copy.

## Stop the test server

Wait for work to finish. Run `ev stop` in the shell where you set
`EV_STATE`. This stops the server for all its clients. It leaves the
journals in `$dev`. Close that shell to drop the temporary settings.

## If it fails

| Symptom | Check |
| --- | --- |
| Cargo cannot fetch `ev-ui` | Check network access to GitHub, Git’s HTTPS configuration and the pinned revision in `Cargo.toml`. |
| `too long for a Unix socket` | Set `EV_STATE` to a shorter absolute path before starting either process. |
| `server did not start within 15 seconds` | Read `$EV_STATE/server.log` and check directory permissions. |
| `local server speaks API` | Compare `api` with `client_api` in `ev status --json`. Check `EV_STATE`. Give the new build a fresh state directory. |
| `effort is unsupported` | [Check the server defaults](server.md#repair-a-bad-configuration). |
| Codex or OpenRouter cannot sign in | Check the credentials available to the account that started the server. |
| Claude cannot sign in | Check `claude auth status` and `PATH` in the shell that created the session. After a restart, check the shell that started the server. |

[Documentation](README.md)
