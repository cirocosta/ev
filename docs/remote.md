# Remote machines

A remote session runs on another ev server. That server supplies the directory,
tools, provider credentials, and project configuration. Connecting does not
copy your repository or environment.

Use Tailscale for same-user device discovery, SSH workers for existing SSH
access, or a named HTTP remote for an explicitly configured endpoint.

## Tailscale

Run Tailscale and ev on each machine. `ev serve` keeps a server in the foreground;
ordinary session commands start the local server when needed.

```sh
ev machines
ev --remote MACHINE --cwd /absolute/path/on/server --permissions ask
ev sessions --remote MACHINE
ev resume --remote MACHINE SESSION_ID
```

Replace `MACHINE` and `SESSION_ID` with the discovered name and session ID.
Without `--cwd`, a remote session uses the server's start directory. Avoid an
unquoted `~` in remote CLI paths: your local shell would expand it first.

The server admits Tailscale devices belonging to the same user without a bearer
token. Tailnet serving is enabled by default. Set `"tailscale": false` in the
server's `$EV_HOME/settings.json`, or start with `ev serve --tailscale=false`,
to disable it. This does not disable SSH workers.

## SSH workers

First verify SSH authentication and the host key with `ssh ALIAS` in a terminal.
Use OpenSSH with Unix-socket forwarding and multiplexing support. ev does not
accept unknown host keys or perform interactive SSH authentication.

In the viewer, select **Find SSH hosts** or **Add machine manually** beside a
machine selector or the sidebar's **Cluster** header:

1. Choose an SSH alias or enter `user@host`.
2. Select **Connect** to inspect that host and discover its ev socket.
3. If setup is needed, review the separate confirmation before starting or
   installing ev there.

Host suggestions come from local SSH configuration; listing them does not
connect or execute SSH. **Advanced** accepts a custom connection name, config
file, or absolute remote socket path. Use a socket override when the remote
service has a custom `EV_STATE` that discovery cannot infer.

Install locally with `make install INSTALL_WORKERS=1` to create the
[worker bundle](install.md), or supply prebuilt `WORKER_ARTIFACTS`. Plain
`make install` installs only the native CLI and viewer. Setup can transfer a
bundled Rust binary for Linux or macOS on amd64 or arm64. The host needs no Rust
toolchain. ev checks the binary's SHA-256, uses no sudo,
and does not overwrite a binary on `PATH`. It installs under
`~/.local/share/ev/ssh/bin/DIGEST/ev`, where `DIGEST` is its SHA-256, and uses state under
`~/.local/share/ev/ssh/state`, a Unix listener, and Tailscale disabled.
It does not replace a running server. Provider credentials remain your
responsibility on that host. The viewer and standalone validator are not in the
worker bundle.

A failed or cancelled setup can leave an installed binary or running service.
Inspect the destination before retrying. Removing a connection stops the local
tunnel, not the remote service.

### Saved connections

Manage connections in **Settings > General > SSH workers**, or merge entries
into the local daemon's `$EV_HOME/settings.json`:

```json
{
  "ssh_workers": [
    {
      "name": "build",
      "host": "buildbox",
      "socket": "/home/me/.local/state/ev/ev.sock"
    }
  ]
}
```

Replace the host and socket with your actual SSH alias and remote socket.
An optional `config` field selects an absolute SSH config file. Config and socket
paths are literal: no tilde or environment expansion, colons, percent signs,
dollar signs, or control characters. Socket paths also exclude backslashes.
Names use lowercase letters, digits, underscores, and hyphens, beginning with a
letter or digit. `local` is reserved; at most 32 workers can be configured.

Always use the qualified identity:

```sh
ev machines
ev --remote ssh:build --cwd /home/me/project --permissions ask
ev resume --remote ssh:build SESSION_ID
```

The daemon maintains and retries tunnels in the background. Worker settings
reload automatically; invalid settings preserve the last good workers and
produce a server-log diagnostic. Remove an entry or use `"ssh_workers": []`
to stop its tunnel.

SSH configuration is trusted executable configuration: `ProxyCommand` and
`Match exec` can execute local programs when connecting. The forwarded Unix
API grants the remote account's ev authority, not just permission to create a
session. Workers are local connections; other servers do not recursively
discover them, and they do not participate in memory synchronization.

## Named HTTP remotes

On the destination, choose an address on a trusted private network:

```sh
ev serve --listen 192.168.1.20:7448
```

The listener uses plain HTTP with a bearer token, not TLS. Do not expose it to
an untrusted network. The server prints an add command. For the default state
path, transfer the token through SSH without printing it:

```sh
ssh host 'cat ~/.local/state/ev/server-token' | \
  ev remote add host --url http://192.168.1.20:7448 --token-stdin
```

Replace `host`, address, and token path for your server. Then use:

```sh
ev remote list
ev --remote host --permissions ask
ev remote remove host
```

`--default` on `remote add` chooses the entry used by `--remote default`; it does
not make ordinary local commands remote. Saved URLs and tokens live in the
client's private `$EV_STATE/remotes.json`.

## Diagnose a connection

`ev machines` shows availability and diagnostics for discovered machines and
SSH workers. Verify remote directory paths, credentials, and socket permissions
on the destination. A lost session-creation response does not mean creation
failed; inspect existing sessions before trying again.

[Project retry](projects.md#resume-or-retry) preserves an original request.
[Diagnostic steps](troubleshooting.md#a-remote-machine-is-unavailable) cover
transport failures.
