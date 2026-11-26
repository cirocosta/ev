# HTTP API example

See [HTTP API](http-api.md) for setup and conventions.

## A complete exchange

This creates a session, takes control, sends a prompt, and follows it.
The session runs in the `ask` permission mode, so it will stop at an
`approval` record before it runs a command.

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
call() { curl -s --unix-socket "$sock" -H 'X-Ev-Client: my-script' "$@"; }
id="$(openssl rand -hex 16)"

call -d "{\"id\":\"$id\",\"cwd\":\"$PWD\",\"permissions\":\"ask\"}" \
  http://localhost/v1/sessions
call -d '{"type":"control.claim"}' \
  "http://localhost/v1/sessions/$id/commands"
call -d "{\"type\":\"input.submit\",\"id\":\"$(openssl rand -hex 16)\",
  \"mode\":\"queue\",\"text\":\"explain this repository\"}" \
  "http://localhost/v1/sessions/$id/commands"
call -N "http://localhost/v1/sessions/$id/events?after=0"
```

### Approve a tool call

In the `ask` permission mode, a tool call that has an effect, such as a
shell command or a file write, waits for a decision. Some tool calls need
a person's decision in `full-access` too; their `approval` record has
`required` true. A `read-only` session records no `approval`: it fails
each such call itself.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Server
    S-->>C: message record (assistant, tool_calls)
    S-->>C: approval record
    Note over S: the turn waits
    C->>S: POST commands (approval.decide)
    S-->>C: 200 {"seq": N}
    S-->>C: decision record
    Note over S: the tool runs if approved
    S-->>C: message record (tool)
    S-->>C: turn.end record
```

**Approving lets the model run that command or edit as the server's
user.** Read `tool` and `effect` in the `approval` record, and the
`arguments` of the tool call that `call_id` names, before you approve.

1. Find the approval id. In the event stream, it is `approval.id` of
   the `approval` record. Without the stream, read the session entry:
   its `status` is `approval` and it carries the same payload. This
   needs `jq`:

   ```sh
   approval="$(call "http://localhost/v1/sessions/$id" | jq -r .approval.id)"
   ```

2. Send the decision from the client that controls the session:

   ```sh
   call -d "{\"type\":\"approval.decide\",\"approval\":\"$approval\",\"approved\":true}" \
     "http://localhost/v1/sessions/$id/commands"
   ```

3. Follow the stream. A `decision` record appears, then the tool's
   `message` record, and the turn continues to its `turn.end`.

With `"approved": false` the tool does not run: its `message` record
has `failed` true, and the model continues with that result. The turn
waits for a decision without a time limit; `turn.interrupt` ends it.
[Session commands](http-api-commands.md) lists the errors of
`approval.decide`.
