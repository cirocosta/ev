# HTTP API example

See [HTTP API](http-api.md) for setup and conventions.

## A complete exchange

This creates a session, takes control, sends a prompt, and follows it.
It needs `jq` and a server advertising `session-inputs-v3`. The session
runs in the `ask` permission mode, so it may stop for approval.

```sh
sock="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
call() { curl -fsS --unix-socket "$sock" -H 'X-Ev-Client: my-script' "$@"; }
call http://localhost/v1/info | jq -e '.api == 9 and (.capabilities | index("session-inputs-v3") != null)' >/dev/null || exit 1
id="$(openssl rand -hex 16)"
input="$(openssl rand -hex 16)"
create="$(jq -nc --arg id "$id" --arg cwd "$PWD" '{id:$id,cwd:$cwd,permissions:"ask"}')"
entry="$(call -d "$create" http://localhost/v1/sessions)" || exit 1
incarnation="$(printf '%s' "$entry" | jq -er '.incarnation | select(type == "string" and length > 0)')" || exit 1
claim="$(jq -nc --arg life "$incarnation" '{type:"control.claim",expected_incarnation:$life}')"
request="$(jq -nc --arg id "$input" --arg life "$incarnation" '{type:"input.submit",id:$id,mode:"queue",text:"explain this repository",expected_incarnation:$life}')"
call -d "$claim" "http://localhost/v1/sessions/$id/commands" || exit 1
call -d "$request" "http://localhost/v1/sessions/$id/commands" || exit 1
call -N "http://localhost/v1/sessions/$id/events?after=0"
```

A script that must recover a lost submit response should persist `request`,
`id`, `incarnation`, and the selected owner before sending. See [input
recovery](http-api-session-recovery.md#recover-input) before retrying.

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
