# GitHub

Inspect a pull request, trace a failed job and recover a comment after a
lost reply. These examples use the [GitHub fixture](../scripts/github-fixture.py).
All changes stay in its memory. You need Python 3, curl with
`--fail-with-body`, jq, OpenSSL and a [local build](../README.md#build-locally).
You can run the examples without a model or a GitHub account.

## Start the fixture

In one terminal, run this at the repository root. Leave it running.
The fixture drops the first new comment's reply and hides the comment
for five seconds.

```sh
python3 scripts/github-fixture.py --drop --lag 5 --port 7470
```

In a new shell at the repository root, start a separate ev server.
Keep this shell for the rest of the examples. Stop if any command fails.

```sh
set -eu
test -x target/debug/ev
dev=$(mktemp -d /tmp/ev-gh.XXXXXX)
export EV_STATE="$dev/state" EV_HOME="$dev/home"
export XDG_CONFIG_HOME="$dev/config" GIT_CONFIG_GLOBAL=/dev/null
export PATH="$PWD/target/debug:$PATH"
umask 077
mkdir "$EV_HOME"
printf '%s\n' '{"tailscale":false}' >"$EV_HOME/settings.json"
cat >"$EV_HOME/github.json" <<'EOF'
{
  "api_url": "http://127.0.0.1:7470",
  "web_url": "http://127.0.0.1:7470",
  "token": "fixture",
  "repositories": ["fixture/app"],
  "warm_pull_requests_per_hour": 0
}
EOF
ev sessions --json
```

Verify the server's account before using it. Expect `fixture-bot` and
`fixture/app`.

```sh
base=http://localhost/v1/github
repo=$base/repos/fixture/app
ev_api() {
    curl --silent --show-error --fail-with-body --unix-socket "$EV_STATE/ev.sock" \
        -H "X-Ev-Client: github-example-$$" -H 'Content-Type: application/json' "$@"
}
ev_api "$base" | jq -e '
    select(.login == "fixture-bot" and .web_url == "http://127.0.0.1:7470")
    | {login, repositories}
'
```

## Find the failed attempt

```sh
ev_api "$repo/pulls?state=open&page=1" |
    jq -r '.items[] | [.number, .title] | @tsv'
ev_api "$repo/pulls/42" >"$dev/pull.json"
jq '{head_sha, base_sha, complete, threads:(.threads | length)}' "$dev/pull.json"
```

Follow `next` on a list until it is null. A discussion with
`complete: false` has missing pages. Keep the head and base with the
discussion. A new push can move a review line.

```sh
head=$(jq -er .head_sha "$dev/pull.json")
ev_api "$repo/pulls/42/checks" | jq -e --arg head "$head" '
    select(.evaluated_sha == $head)
    | {coverage, missing, summary,
       failed:[.check_runs[] | select(.outcome == "failed") | {name, actions}]}
'
```

Check both `coverage.check_runs` and `coverage.statuses`. If either is
`partial`, inspect `missing` before drawing conclusions. Reload the pull
request if the revision changed.

The fixture failed lint twice. Job 501 ran the first attempt. Read job
502 to see why the second one failed.

```sh
ev_api "$repo/jobs/502/log?offset=0" |
    jq -r '.segment.text | split("\n")[] | select(contains("##[error]"))'
```

Look for `attempt 2: src/parse.rs:57: this borrow is needless`. Real
logs can span several segments. Use the byte offsets returned by the
[log route](http-api-integrations.md#github).

## Recover a lost reply

Run this only with the fixture above. It posts one comment on issue 7.
Save the request before sending it. Each distinct write needs its own
ID of 32 lowercase hex digits.

```sh
test "$EV_STATE" = "$dev/state"
jq -e '.api_url == "http://127.0.0.1:7470"' "$dev/home/github.json" >/dev/null
request="$dev/comment.json"
if test ! -e "$request"; then
    jq -n --arg id "$(openssl rand -hex 16)" '{
        id:$id, kind:"comment.create", number:7,
        expected_login:"fixture-bot", body:"Reproduced in lint attempt 2."
    }' >"$request"
fi
id=$(jq -er .id "$request")
ev_api "$base" | jq -e '
    .web_url == "http://127.0.0.1:7470" and .login == "fixture-bot"
' >/dev/null
ev_api --data-binary "@$request" "$repo/operations" | jq -e '{id, phase, error}'
```

The fixture accepted the comment. ev reports `unknown` because it
received no confirmation. **Do not send a new comment.** After five
seconds, check the same ID through the repository.

```sh
ev_api "$repo/operations/$id" | jq -e '{phase, receipt, observed_receipt}'
ev_api "$repo/issues/7" | jq -e '[.comments[] | select(.author.login == "fixture-bot")] | length'
```

Expect `phase` to remain `unknown`, an `observed_receipt` with comment
9001 and a count of one. The repository read can find new evidence
without changing the saved result or dispatching a write.

| Phase | Meaning |
| --- | --- |
| `queued` | ev recorded the request. It can still send it, including on restart. |
| `claimed` | A worker picked up the request. It may already have sent it. |
| `applied` | ev has confirmation. Inspect `receipt`. |
| `rejected` | The operation failed. Inspect `error` and any conflict in `current`. |
| `unknown` | The write may have taken effect. Check GitHub before deciding what to do. |

If the reply **from ev to the client** got lost, check the same ID first.
Submitting the original request again can resume queued work. Reusing
an ID with different content returns a conflict.

Use `GET /v1/github/repos/{owner}/{repo}/operations/{id}` or the
`ev_github` tool `get_operation` for observation. The shorter
`GET /v1/github/operations/{id}` **can dispatch queued writes**, including
follow-up label changes. For an uncertain mark-ready request, use
`GET /v1/github/operations/{id}/ready-status`. Direct image uploads have
no operation ID.

Run `ev stop` in the second shell. Press Ctrl-C in the fixture terminal.
Restart both with fresh state to repeat the exercise.

## Use your own account

The server reads `$EV_HOME/github.json` on each request. The default
path is `~/.ev/github.json`. For GitHub.com, a minimal file can use
the server account's `gh` login and limit the integration to one repository.

```json
{"repositories":["octo/widgets"]}
```

Replace `octo/widgets` with your repository. An empty list permits
none. Omitting `repositories` allows every repository the credential
can reach. Both cases show an empty list in `GET /v1/github`.
This setting limits the integration. Session tools can still run shell
commands with the server account's permissions.

A `token` in the file takes precedence. Keep the file private. For
other hosts, supply `api_url`, `web_url` and a token. Use HTTPS except
for loopback tests. Check the login and `item.actions` on the target
before writing. An account or configuration change can prevent access
to an earlier receipt.

Use [workspace inputs](workspaces.md) for a checkout with captured
discussion, [session tools](tools.md#built-in-github-tools) for model
calls and the [route index](http-api-integrations.md#github) for clients.
The [request](../crates/ev-session/src/github/writes/request.rs) defines
the accepted fields, and the
[write service](../crates/ev-session/src/github/writes.rs) the recovery
rules.
