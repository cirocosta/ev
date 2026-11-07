# Decisions in scripts

`ev decide` asks a yes or no question about a working directory and answers
with a verdict from Jev, ev's judge, so a script or CI job can gate on it:

```sh
ev decide "Is the change in change.diff ready to merge? Block on correctness or security bugs." \
  > verdict.json && echo approved
```

It takes the session flags `ev ask` takes (`--cwd`, `--input`, `--remote`,
`--provider`, `--model`, `--effort`, `--permissions`, `--pod`, `--on`). The
question comes from the arguments, or from stdin when there are none. It can
be at most 1905 characters long, which is Jev's instructions limit less the
guard `ev decide` adds.

## How it decides

Jev cannot read files or run commands. `ev decide` therefore starts an
ordinary session, as `ev ask` does, in the current directory or the one
`--cwd` or `--input` gives. The session's agent investigates the question with
its tools, then calls Jev through its `decide` tool, the same typed decision
tool sessions use for second opinions
([decisions.rs](../crates/ev-tools/src/decisions.rs)). The call carries what
the agent found as its state, and one choice question with the options `yes`
and `no`: the caller's question, word for word, with a guard that says to
answer yes only when the evidence shows it.

The answer comes from that tool call's typed result, never from the agent's
prose, and the result is checked as the tool checks it. Jev must answer once,
and only this question: a second answer, an answer to any other question, an
answer from `verify_claim` or `rank_evidence`, or a call to any of the three
from a code-mode script fails the command. Otherwise an agent could ask a
rewording, see a no, and adjust its evidence until Jev says yes. Calls that
failed, as when Jev is unavailable, do not count. Only what follows the
command's own input counts, so a turn still running in a session resumed with
`--id` cannot supply the answer. One gap remains: a subagent the session
delegates to can ask Jev, and its calls are not checked.
As with Jev's turn verdicts, an answer counts only at a confidence of 0.8 or
more.

The agent is told not to change files, but it runs with the session's usual
permissions; give it a copy through `--input` when that matters. Approvals
and questions are refused, as for `ev ask`.

Jev needs the Decisions role enabled, with its credentials, in the viewer's
Settings > Defaults. Without it the session cannot call Jev, and `ev decide`
fails.

The viewer runs only on macOS, and one connected over the network cannot set
the key. Elsewhere, as on a Linux CI host, make both changes over the server's
Unix socket ([routes](http-api-routes.md)), with an `X-Ev-Client` header on each
request. Read `revision` and `config.defaults` from
`GET /v1/providers/settings`, then send:

1. `PUT /v1/providers/typesafe/credentials` with
   `{"revision": ..., "source": "key", "key": ...}`.
2. `PUT /v1/providers/defaults` with `{"revision": ..., "defaults": ...}`, the
   defaults you read with `decisions.enabled` set to true.

`GET /v1/info` then lists `goals` in `capabilities`. If `ev decide` still says
the session never asked Jev, its agent ended the turn without calling `decide`.

## Output

The session ID, the agent's prose, and any refusal go to stderr. With an answer,
stdout gets one line of JSON:

```json
{"session":"0d6c…","decision":"no","reason":"Not ready: parse() panics on empty input.","evidence":"src/parse.rs:42 indexes the first byte without a length check …","choice":"no","confidence":0.94,"probabilities":{"no":0.94,"yes":0.06},"model":"jev-1.14.0","usage":{"input_tokens":812,"output_tokens":3}}
```

| Field | Meaning |
| --- | --- |
| `session` | The session that investigated, for `ev resume` or `ev view` |
| `decision` | `yes`, `no`, or `uncertain` when Jev's confidence is below 0.8 |
| `reason` | The agent's closing summary |
| `evidence` | The findings the agent gave Jev, which is all Jev judged |
| `choice` | Jev's pick, `yes` or `no`, whatever its confidence |
| `confidence` | Jev's confidence in `choice`, from 0 to 1 |
| `probabilities` | How likely Jev found each option |
| `model`, `usage` | The Jev model and the tokens it used |

## Exit status

| Status | Meaning | Stdout |
| --- | --- | --- |
| 0 | `decision` is `yes` | the JSON |
| 1 | `decision` is `no` or `uncertain` | the JSON |
| 2 | a usage error, such as a missing or overlong question; also `--help` | empty |
| 3 | no answer: the server, the turn, or Jev failed, or Jev was asked twice, another question, or never | empty |

A script that must tell "no" from "could not decide" checks for 1 and 3.
