# Run a terminal on the session host

A terminal is a login shell with its own ID. The server owns the
shell, pseudo-terminal (PTY) and screen. An attached client sends
keys and draws cells. Disconnecting leaves the shell running.

Use [`shell.run`](http-commands.md#run-a-shell-command) to record a
command and its output in the session journal. Use a terminal for a
shell you drive yourself. The server does not send its screen to the
model.

## Start a shell

Use a [test server](quickstart.md) and run the commands in one
disposable shell at the checkout root. You need OpenSSL, jq and curl with
`--fail-with-body`. No model is needed. Check the
[server API](http-api.md#check-the-server) first.

The server starts `$SHELL -l` in the session directory. If `SHELL`
is unset it uses `/bin/sh`. Login files run as the server user, even
in a temporary directory.

```sh
set -eu
work=$(mktemp -d /tmp/ev-term.XXXXXX)
printf 'Terminal guide\n' >"$work/README"
base=http://localhost/v1
socket=$EV_STATE/ev.sock
client="term-$(openssl rand -hex 16)"
api() {
    curl -sS --fail-with-body --unix-socket "$socket" \
        -H "X-Ev-Client: $client" -H 'Content-Type: application/json' "$@"
}
sid=$(openssl rand -hex 16)
create=$(jq -nc --arg id "$sid" --arg cwd "$work" '{id:$id, cwd:$cwd}')
entry=$(api --data "$create" "$base/sessions")
printf '%s\n' "$entry" | jq -er --arg id "$sid" 'select(.id == $id) | .id'
terminal=$(openssl rand -hex 16)
body=$(jq -nc --arg tid "$terminal" --arg sid "$sid" '
    {id:$tid, session:$sid, size:{cols:80, rows:24}}')
url=$base/terminals/$terminal
printf 'session=%s terminal=%s\n' "$sid" "$terminal"
info=$(api --data "$body" "$base/terminals")
printf '%s\n' "$info" | jq .
api "$url" | jq .
```

Both requests return `id`, `session`, `cwd` and `exited`. The shell
gets `EV_SESSION` set to the session ID and `EV_TERM=1`.

Choose a fresh 32-digit lowercase hex ID for each terminal. Set
`cols` to 2..500 and `rows` to 1..200, with at most 50,000 cells.
Optional `cell_width` and `cell_height` in pixels default to 0 and
can be at most 512. An invalid size returns HTTP 400.

### Retry a create

Repeat the same request with the same ID while the same server and
session are running. A second create with a different size returns
409. Resize over the WebSocket instead.

```sh
api --data "$body" "$base/terminals" | jq .
api "$base/terminals" | jq --arg id "$sid" '.terminals[] | select(.session == $id)'
```

The list covers the whole server. The example selects one session.
A shell that exited can still appear with `exited: true`. Repeating
its create request will not restart it. At 32 terminals the server
can discard an exited one to make room. If none can be freed,
create returns 409.

## See the screen on macOS

Run [Desk's terminal demo](../crates/ev-desk/examples/term_demo.rs).
It opens a **second** terminal for the same session, types
`echo hello; ls`, saves the window and closes its terminal.

```sh
shots=$(mktemp -d /tmp/ev-term-shots.XXXXXX)
cargo run --locked -p ev-desk --example term_demo -- \
    --real "$sid" --screenshot "$shots"
ls "$shots/07-real.png"
api "$url" | jq .
```

Look for `hello` and `README` in the output. The demo should report
`after close: status Closed`. The first shell should still report
`exited: false`.
The image can include your prompt and login messages.

## Attach a client

Upgrade `GET /v1/terminals/{id}/attach` to a WebSocket over HTTP/1.1.
Use the same [authentication and client header](http-api.md)
as for HTTP. Omit `Origin`. The server accepts up to 128 concurrent
attachments. For a light background add `?appearance=light` to
create **and** to each attach. An attach without it sets dark
colors. Repeating a create leaves existing colors alone.

A new attachment takes over the terminal. The previous viewer loses
its connection, possibly without a final message. This is independent
of who controls the session. Offer to reconnect on request. An
automatic retry could take the terminal back from another viewer.

Wait for the first state before sending input. To reconnect, attach
to the same ID and inspect the screen. The server keeps the previous
size. Send `Resize` if the window changed. **Never replay keys or
paste automatically.** The shell may already have acted on them.
A 404 after a server restart means there is no shell to resume.

Use [`Client::attach_terminal`](../crates/ev-client/src/terminal.rs)
from Rust. Read `connection.frames` and call `connection.input.send`.
Dropping the connection detaches. For a client in another language,
follow the [binary codec](../crates/ev-protocol/src/terminal.rs).
Each binary message carries one version 1 `Frame` from the server
or one `Command` from the client.

### Apply screen updates

1. On `State` with `base == 0`, replace the screen and history.
   Save `attachment`, `epoch` and `revision`. If the scrollback
   exceeds 256 rows, it arrives in later updates.
2. For a delta, require the same epoch and `base` equal to the last
   applied revision. Read `rows` by ID. Drop `history_drop` lines
   from the front, append `history_add` and use `live` for the
   visible row order. A row can move into history without its text
   being sent again. Changes can also replace a retained row.
   Keep the old screen until all IDs resolve. On success, save
   the new revision.
3. If a delta does not fit, request `Resync`. Keep reading until
   `base == 0`. Older deltas can still be in flight.
4. Report `Seen(revision)` with sequence 0 as you consume states.
   Without these reports the server can pause updates for five
   seconds at a time. `ev-client` sends them for you.

Use the widths and UTF-8 byte ends in `glyphs` for non-ASCII runs.
See [Desk's screen replica](../crates/ev-live/src/terminal/replica.rs)
for row retention, colors and scrollback. `Exit` reports the shell's
exit code when known. After `Error`, read `GET /v1/terminals/{id}`
and check `exited`. The shell can outlive a failed attachment.

Frames are limited to 8 MiB. Omit `x-ev-terminal-deflate` for plain
frames. If the header is present, keep a single raw DEFLATE decoder
for the server-to-client stream. The server flushes at each message.
Client commands stay uncompressed.

### Send input

Copy `attachment` from the state into every command. Start `sequence`
at 1 for each attachment and increase it on every command except
`Seen`. A duplicate or older number ends the attachment.

| Input | Use |
| --- | --- |
| `Key` | A key and its modifiers. The server applies terminal modes. |
| `Text` | Literal UTF-8 input, up to 64 KiB. |
| `Paste` | Up to 64 KiB. The server removes ESC and U+009B and honors bracketed paste mode. |
| `Resize` | A new size. A grid change produces a full state. |
| `Appearance` | Change the default colors. |
| `Resync` | Request a full state. |

Use a single character or a [key name](../crates/ev-protocol/src/terminal/keys.rs)
such as `enter` or `backspace`. The server ignores unknown names.
Combine modifier bits for Shift (1), Alt (2) and Control (4).

## Close the terminal

Close only the terminal you own. Deleting a running terminal stops
its shell. Closing the session closes all of its terminals.

```sh
api -X DELETE "$url"
ev close "$sid"
```

A repeated delete is safe. If the user cancels while create is
pending, delete that ID even if you have no reply yet. A create
already starting can return 409. The daemon remembers recently
closed IDs so a later create returns 404. Always pick a new ID
for the next shell.

[Server routes](http-api-routes.md#terminals) | [Desk](desk.md)
