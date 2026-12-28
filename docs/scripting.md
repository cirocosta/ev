# Run ev from a script

Use `ev ask --json` for one answer. Use `--detach --json` to start
work you can wait for later. Keep the **session and turn IDs**.
Another client can start the next turn before your script reads the
answer.

## Read one answer

Use the [test server](quickstart.md) and `jq`. Run these examples
in one shell. Keep prompts and answers in a private directory.

```sh
lab=$(mktemp -d) || exit 1
mkdir "$lab/work"
printf 'red\nblue\ngreen\n' |
    ev ask --cwd "$lab/work" --stdin --json \
        'Which color comes second? Reply in one word. Use no tools.' \
        > "$lab/reply.json" || exit 1
jq -er .answer "$lab/reply.json"
sid=$(jq -er .session "$lab/reply.json") || exit 1
```

`--stdin` appends the pipe to the prompt. The answer should be
`blue`. Diagnostics go to standard error. Use `.usage` for token
counts. For a yes or no decision, see [Decisions](tools.md#decisions).

## Start work and wait

Continue the idle session. `--detach` returns once the server accepts
the input. Save the receipt before doing anything else.

```sh
ev ask --id "$sid" --detach --json \
    'List all three colors in reverse order. Use no tools.' \
    > "$lab/request.json" || exit 1
turn=$(jq -er .turn "$lab/request.json") || exit 1
```

Read the exit status before passing output to `jq`. Repeat just this
block to keep waiting after a timeout.

```sh
code=0
ev wait --turn "$turn" --timeout 60 --json "$sid" \
    > "$lab/result.json" || code=$?
case "$code" in
    0) jq -er .answer "$lab/result.json" ;;
    4) jq .question "$lab/result.json"
       printf 'Answer in a terminal with ev resume %s\n' "$sid" ;;
    5) printf 'Still waiting for turn %s in %s\n' "$turn" "$sid" ;;
    *) cat "$lab/result.json" >&2
       exit "$code" ;;
esac
```

| `ev wait` exit | Meaning |
| --- | --- |
| 0 | The selected turn finished successfully. |
| 1 | The turn failed or was interrupted, or the client could not read it. Check stderr and any JSON error. |
| 2 | Invalid arguments. |
| 4 | A blocking question needs an answer. |
| 5 | The timeout expired. Waiting stops. The turn can continue. |

`--timeout` takes positive seconds, including fractions. Omit it to
wait indefinitely. A signal to a foreground `ev ask` can interrupt
the work. To bound just the wait, detach first.

`ev wait` takes no control. Without `--turn` it can report an older
answer while your input is still queued. An exact wait ends with that
turn. A foreground `ev ask` also waits for delegated work and follow-up
turns. Check for an idle session before another `ev ask --id`.

```sh
ev sessions --json "$sid" | jq '.[0] | {status, turn}'
ev show --transcript --last 2 "$sid"
```

## Change course

Both commands below can take control from another client. Use one on
a running session.

```text
ev steer --json "$sid" 'Also give the French names.'
ev interrupt --json "$sid"
```

* `steer` sends a message to the running turn and returns its ID.
  Use `ev wait` for the outcome. If the session is idle, use
  `ev ask --id` to start a turn.
* `interrupt` waits for the observed turn to end. Check `.status`.
  It can return success with `idle` or with the result of a turn
  that finished before the interrupt arrived. A queued card reply
  can still start another turn.

## Handle questions

The tool determines where the question appears.

| Tool | Effect | How to answer |
| --- | --- | --- |
| `ask` | A detached turn pauses. `ev wait` exits 4. | Run `ev resume ID` in a terminal. |
| `ask_async` | The model can continue. The session can become idle with a card open. | Read `ev questions list ID` and reply to the card. |

A foreground `ev ask` leaves a blocking question blank and continues.
Use `--detach` if a person needs to choose. A blocking question does
not appear in `ev questions list`.

## Reply to a card

This example uses a session with one open card. The card asks which
build to check and lists `Debug` and `Release` in that order. Set
`sid` to the full session ID. Use the same [remote](remote.md)
on every call if the session lives elsewhere.

```sh
reply=$(mktemp -d) || exit 1
printf 'Keep the reply files in %s\n' "$reply" >&2
ev questions list "$sid" > "$reply/list" || exit 1
q=$(jq -er 'select(length == 1) | .[0].target.question' "$reply/list") || exit 1
ev questions show "$sid" "$q" > "$reply/card" || exit 1
jq '.card | {status, questions: .post.questions}' "$reply/card"
```

Read the question before answering. Keep the target from the server.
Option indexes start at **zero**. The following selects `Release`.
For a written reply use `[{"text":"Use the nightly build."}]`.
Give one answer per question, in order.

```sh
jq -e 'select(.card.status == "open") |
    select([.card.post.questions[].options | map(.title)] == [["Debug","Release"]]) |
    .target' "$reply/card" > "$reply/target" || exit 1
printf '%s\n' '[{"options":[1]}]' > "$reply/answers"
openssl rand -hex 16 > "$reply/op" || exit 1
```

Send one operation. A reply can start work. If the connection drops,
repeat only this block with the **same files**. A new operation ID
means a new request.

```sh
ev questions reply --target "$reply/target" --answers "$reply/answers" \
    --operation-id "$(cat "$reply/op")" > "$reply/receipt" || exit 1
jq '{question, operation_id, input, seq}' "$reply/receipt"
```

If another client has control, the server can refuse the reply.
Have that client release control. To take it away explicitly, add
`--take-control` to the same command. The CLI tries to release its
claim before it exits. A replay of an accepted operation returns the
original receipt without taking control again.

## Find the turn that took an input

The receipt identifies an **input**. It can join a turn that already
exists. Look up its delivery on the original server. For a new session,
the card's `target.lineage` names the session **incarnation**.
The input's `lineage` names a journal and can change during recovery.
The check below stops if the incarnation differs or is absent.

```sh
wait_for_reply() {
    input=$(jq -er .input "$1") || return 1
    ev show --input-status "$input" "$sid" > "$reply/status" || return 1
    state=$(jq -er --slurpfile target "$reply/target" '
        select(.incarnation == $target[0].lineage) | .status
    ' "$reply/status") || return 1
    case "$state" in
        delivered)
            turn=$(jq -er .turn "$reply/status") || return 1
            ev wait --turn "$turn" --timeout 60 --json "$sid" ;;
        queued) echo 'Check this input again.' >&2; return 5 ;;
        *) ev questions show "$sid" "$q" >&2; return 1 ;;
    esac
}
wait_for_reply "$reply/receipt"
```

* `queued` means the server accepted the input. Repeat the lookup.
* `delivered` means it entered the conversation. A turn can still
  fail. Wait only when the record supplies a turn ID.
* `consumed` means a separate turn took a shell or compaction request.
  If you pass that input ID to `ev wait --turn`, it exits 1 and names
  the turn in the diagnostic. Wait with the reported turn ID. Do not
  run the command again.
* `discarded` means the input left the queue without delivery.

## Resume an interrupted delivery

The server can recover a queued answer after a crash and set it
aside. The **input** shows `discarded`. The **card** shows
`delivery_interrupted` and keeps the original answers.

Inspect the card again. A `journaled` answer has a local record.
If `delivery_uncertain` is true, inspect the transcript before acting.
Only resume the interrupted attempt you just checked.

```sh
ev questions show "$sid" "$q" > "$reply/check" || exit 1
jq -er --slurpfile target "$reply/target" '
    select(.target == $target[0]) | .card |
    select(.status == "delivery_interrupted" and .delivery_uncertain == false) |
    .attempt' "$reply/check" > "$reply/attempt" || exit 1
openssl rand -hex 16 > "$reply/resume-op" || exit 1
```

Resume with a **new** operation ID. A retry of this resume uses
the same ID and interrupted input.

```sh
ev questions resume --target "$reply/target" --interrupted-input "$(cat "$reply/attempt")" \
    --operation-id "$(cat "$reply/resume-op")" > "$reply/resumed" || exit 1
wait_for_reply "$reply/resumed"
```

Follow the new input. Use `ev questions close` to dismiss an open or
interrupted card without sending an answer. See `ev help questions`.

[Terminal sessions](sessions.md) | [HTTP API](http-api.md) | [Documentation](README.md)
