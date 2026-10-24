# Remote machines

Remote sessions run on another ev server. That server owns the working directory,
tools, provider credentials, and project configuration. A connection does not
copy your checkout or environment.

Choose Tailscale for device discovery, SSH workers for existing SSH access, or a
named HTTP remote for an explicitly configured endpoint. Install ev locally
first; see [installation](install.md).

## Connect through Tailscale

Run Tailscale and ev on each machine. `ev serve` runs in the foreground; ordinary
session commands start a local server when needed.

```sh
ev machines
ev --remote MACHINE --cwd /absolute/path/on/server --permissions ask
ev sessions --remote MACHINE
ev resume --remote MACHINE SESSION_ID
```

Replace `MACHINE` with a discovered name and use a directory on that server.
Without `--cwd`, a remote session uses the server's start directory. An unquoted
`~` expands in your local shell before ev receives it; prefer absolute paths.

Tailnet serving is enabled by default. The listener accepts devices belonging to
the same Tailscale user as the server owner without a bearer token. To disable
it, set `"tailscale": false` in the server's settings or start:

```sh
ev serve --tailscale=false
```

This does not disable SSH workers. See [configuration](configuration.md).

## Connect through SSH

First run `ssh ALIAS` in a terminal to verify authentication and the host key.
ev requires OpenSSH with Unix-socket forwarding and multiplexing support.
It does not accept unknown host keys or perform interactive SSH authentication.

In the viewer, choose **Find SSH hosts** or **Add machine manually** beside a
machine selector or the sidebar's **Cluster** header:

1. Select an SSH alias or enter `user@host`.
2. Choose **Connect** to inspect the host and discover its ev socket.
3. If setup is needed, review the separate confirmation before installing or
   starting ev there.

Listing SSH suggestions reads local configuration without connecting. **Advanced**
accepts a connection name, config file, or absolute remote socket path. Use a
socket override when the remote server has a custom state directory.

Setup needs the optional portable worker bundle on your local installation:

```sh
make install INSTALL_WORKERS=1
```

This is separate from plain `make install`, which installs native `ev` and
`ev-view`. See [installation](install.md) for producer prerequisites and prebuilt
`WORKER_ARTIFACTS`.

The bundle contains Rust workers for Linux and macOS on amd64 and arm64.
The destination needs no Rust toolchain. Setup verifies SHA-256, uses no sudo,
and does not overwrite an executable on `PATH`. It installs a digest-addressed
binary below `~/.local/share/ev/ssh/bin/` and uses
`~/.local/share/ev/ssh/state` for its Unix-only server, with Tailscale disabled.
It does not replace a running server. Configure provider credentials on that host;
see [providers](providers.md).

Failed or cancelled setup may leave a binary or service behind. Inspect the host
before retrying. Removing a connection stops the local tunnel, not the remote
service.

## Save an SSH worker

Use **Settings > General > SSH workers**, or merge this into the local daemon's
`$EV_HOME/settings.json`:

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

Replace the host and socket. Optional `config` selects an absolute SSH config file.
Config and socket paths are literal; they do not expand `~` or environment
variables. Names use lowercase letters, digits, underscores, and hyphens, starting
with a letter or digit. `local` is reserved. At most 32 workers are allowed.

Use the qualified name:

```sh
ev machines
ev --remote ssh:build --cwd /home/me/project --permissions ask
ev resume --remote ssh:build SESSION_ID
```

Settings reload automatically. Invalid updates keep the last valid workers and
produce a server-log diagnostic. Remove an entry or set `"ssh_workers": []` to
stop its tunnel. The daemon retries disconnected tunnels in the background.

SSH configuration is trusted executable configuration: `ProxyCommand` and
`Match exec` can run local programs. The forwarded API grants the remote account's
ev authority. Other servers do not recursively discover these workers, and SSH
workers do not participate in project-memory synchronization.

## Add a named HTTP remote

Choose an address on a trusted private network on the destination:

```sh
ev serve --listen 192.168.1.20:7448
```

This listener uses plain HTTP with a bearer token, not TLS. Do not expose it to an
untrusted network. The server prints an add command. For the default state path,
transfer the token through SSH without printing it:

```sh
ssh host 'cat ~/.local/state/ev/server-token' | \
  ev remote add host --url http://192.168.1.20:7448 --token-stdin
```

Replace the host, address, and token path. Then use:

```sh
ev remote list
ev --remote host --permissions ask
ev remote remove host
```

Adding `--default` selects the entry used by `--remote default`; ordinary local
commands remain local. Saved URLs and tokens live in private
`$EV_STATE/remotes.json` on the client.

`ev machines` reports discovery and SSH diagnostics. Check paths and credentials
on the destination when a connection works but execution fails. For a lost project
creation response, use the saved [project retry](projects.md) request.
See [troubleshooting](troubleshooting.md) for connection failures.
