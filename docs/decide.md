# Decisions in scripts

`ev decide QUESTION` runs a session, one unit of agent work, in which an
agent investigates your question with its tools (capabilities the session
offers the model). It then calls the `decide` tool, which asks Jev, ev's
judge, for a yes or no answer based only on the evidence the agent sends.
The command prints a yes, no, or uncertain verdict as JSON and sets its
exit status, so scripts and continuous integration (CI) jobs can gate on
it. Read [Getting started](getting-started.md) first.

The question and evidence go to TypeSafe's external Jev API at
`api.typesafe.ai`. The default permission mode, `full-access`, lets the
agent run commands and change files without asking for approval; see
[Permissions and approvals](getting-started.md#permissions-and-approvals).
To have it work on a copy rather than your checkout, pass the files with
`--input`, which copies a named source into the session's working
directory; see [Inputs](sessions.md#inputs). The copy is not a sandbox: the
agent can still reach other paths that the ev server's account can access.

## Enable Jev

Jev stays off until you enable the Decisions role. A role assigns a
connection and model to one purpose. A connection is a configured provider
entry; see [Connections and roles](providers.md#connections-and-roles). The
same role also powers goals (objectives the server checks for completion)
and plan implementation; see [Plan mode](ev-view/planning.md).

On macOS, use the desktop viewer ([Viewer overview](ev-view/README.md))
connected to the server on the same machine:

1. Open **Settings** > **Providers** and select the **Typesafe** connection
   (`typesafe`). Enter its API key in the connection editor and click
   **Set key**.
2. Open **Settings** > **Defaults**. Under **Decisions**, select that
   connection and toggle **Disabled** to **Enabled**. The role uses model
   `jev-1.14.0`.
3. Set **Budget (runs per hour, positive when enabled)** to a positive
   integer, then click **Save**. The default budget is 20 Jev calls per
   rolling 1 h. Every session on the server shares it, including the checks
   that decide whether a goal is complete.

An exhausted budget prevents a Jev call. If the session cannot obtain a
valid answer, `ev decide` exits 3. A server started with `EV_ROUTINES=off`
disables both the Background role (background model tasks) and the
Decisions role regardless of saved settings.
`GET /v1/providers/settings` reports that variable under `overrides`.

### Setup over HTTP

The viewer runs only on macOS, and network clients cannot set provider keys.
On Linux or another headless machine, use the server's Unix socket. Read
[Reach the server](http-api.md#reach-the-server) for socket access and
[HTTP API routes](http-api-routes.md) for the provider routes.

With the server running, `curl` and `jq` installed, and your key exported as
`TYPESAFE_API_KEY`, run this procedure in one shell on the server's machine,
and stop if a step fails. It assumes the built-in `typesafe` connection
exists.

1. Read the settings and retain their revision:

   ```sh
   : "${TYPESAFE_API_KEY:?Export your TypeSafe API key first}"
   socket="${EV_STATE:-$HOME/.local/state/ev}/ev.sock"
   api() {
     curl --fail --silent --show-error --unix-socket "$socket" \
       -H 'X-Ev-Client: jev-setup' "$@"
   }
   snapshot=$(api http://localhost/v1/providers/settings)
   revision=$(printf '%s' "$snapshot" | jq -er '.revision')
   ```

2. Save the connection's key:

   ```sh
   jq -n --arg revision "$revision" \
     '{revision: $revision, source: "key", key: env.TYPESAFE_API_KEY}' |
     api -X PUT -H 'Content-Type: application/json' --data-binary @- \
       http://localhost/v1/providers/typesafe/credentials >/dev/null
   ```

3. Enable the Decisions role with a budget of 20, preserving the other
   roles' settings:

   ```sh
   printf '%s' "$snapshot" | jq '{revision, defaults: (.config.defaults |
     .decisions.connection = "typesafe" |
     .decisions.model = "jev-1.14.0" |
     .decisions.enabled = true |
     .decisions.budget = 20)}' |
     api -X PUT -H 'Content-Type: application/json' --data-binary @- \
       http://localhost/v1/providers/defaults >/dev/null
   ```

4. Check that the server advertises the `goals` capability. The server
   advertises it only when the effective Decisions role is enabled and its
   connection has a key. The check does not test the external service or
   confirm remaining budget:

   ```sh
   api http://localhost/v1/info |
     jq -e '.capabilities | index("goals") != null'
   ```

Both PUT requests use the same revision: saving credentials writes a
separate auth file and does not change the provider settings revision. If
another client edits settings between requests, the server rejects the
stale revision with 409 `conflict`; read the settings again before
retrying.

Implementation: `Store` in
[config.rs](../crates/ev-provider/src/config.rs),
[ev-server/src/providers.rs](../crates/ev-server/src/providers.rs), and
[settings/providers.rs](../crates/ev-view/src/settings/providers.rs).

## Ask a question

Give the command a yes or no question about the working directory:

```sh
ev decide "Is change.diff free of correctness and security bugs?" \
  > verdict.json && echo approved
```

The question comes from the arguments, or from standard input when there
are none. Its ceiling is 1905 Unicode code points: Jev accepts 2000, and
the command appends a 95-code-point guard telling Jev to answer yes only
when the evidence shows it. Only a confident `yes` exits 0.

The command accepts the session-start flags `--cwd`, `--input`, `--remote`,
`--provider`, `--model`, `--effort`, `--permissions`, `--pod`, `--on`, and
`--image`. Read
[Scripting with ev ask](getting-started.md#scripting-with-ev-ask) for the
shared flags. `--provider`, `--model`, and `--effort` select the
agent that gathers evidence, not Jev.

A pod session runs its shell and file tools in a Kubernetes pod, a Docker
container, or a directory on a machine reached over Secure Shell (SSH).
Pod sessions, including `--pod` and `--on`, do not offer the `decide` tool,
so `ev decide` cannot obtain a verdict in one. Run the gate in a non-pod
session. Read [Pods](remote.md#pods) and
[Tool availability](tools.md#tool-availability) for these execution limits.

Without inputs, a local session uses the caller's current directory unless
`--cwd` selects another. With `--remote`, an omitted `--cwd` uses the remote
server's working directory; pass an absolute path on that server to select
a checkout.

Unlike `ev ask --id ID`, `ev decide` cannot continue an arbitrary session.
It accepts `--id` only to retry an `--input`, `--pod`, or `--on` command,
resuming the session that an earlier invocation created instead of
creating another.

## How it decides

Jev cannot read files or run commands. The agent gathers evidence with its
tools, then calls the `decide` tool directly with:

- `state`: the evidence, including findings and check results.
- `questions`: one choice question with options `yes` and `no`, containing
  your question verbatim and the guard.

Jev judges only the supplied evidence. It cannot check whether the agent
omitted a file, a failed test, or counterevidence.

```mermaid
sequenceDiagram
    participant Script
    participant CLI as ev decide
    participant Server as ev server
    participant Agent as Session agent
    participant Tool as decide tool
    participant Jev
    Script->>CLI: Question and session flags
    CLI->>Server: Submit guarded investigation prompt
    Server->>Agent: Run session to gather evidence
    Agent->>Tool: Evidence and exact choice question
    Tool->>Jev: Send question and evidence
    Jev-->>Tool: Typed answer and confidence
    Tool-->>Agent: Validated result
    Agent-->>Server: Finish with summary
    Server-->>CLI: Session events and tool result
    CLI->>CLI: Validate the gate's single answer
    CLI-->>Script: JSON and exit 0 or 1, or exit 3 with no answer
```

The command takes the verdict from the tool's typed result, never from the
agent's prose. `Transcript::judgment` in
[judge.rs](../crates/ev-cli/src/judge.rs) checks the question and parses the
answer with `Response::parse` in
[decisions.rs](../crates/ev-tools/src/decisions.rs). Invalid metadata or
probabilities fail the command with exit 3 rather than produce a verdict.

A turn runs from the input the model receives to its final reply. The
command accepts exactly one successful Jev answer, from a direct `decide`
call in the turn that its own prompt starts. It fails the gate when:

- A second Jev answer arrives.
- The answer is to a different question.
- The answer comes from `verify_claim` or `rank_evidence`, the other tools
  that ask Jev.
- A code-mode program calls any of these tools. Code mode combines tool
  calls in a program; see [Code mode](tools.md#code-mode).

Failed direct calls do not count as answers. With `--id`, calls made
before the command's own prompt starts are ignored. These checks stop the
agent from trying different questions or evidence until Jev says yes.

The checks cover only the session's own calls. A delegated child session
can ask Jev without those calls being checked; see [Subagents](subagents.md).

## Output

The session ID, the agent's prose, and refusal messages go to standard
error. With a valid answer, standard output contains one line of JSON.
This example uses an abbreviated session ID and illustrative values:

```json
{"session":"0d6c...","decision":"no","reason":"Not ready: parse() panics on empty input.","evidence":"src/parse.rs:42 indexes the first byte without a length check.","choice":"no","confidence":0.94,"probabilities":{"no":0.94,"yes":0.06},"model":"jev-1.14.0","usage":{"input_tokens":812,"output_tokens":3}}
```

| Field | Meaning |
| --- | --- |
| `session` | The session that investigated; use its full ID to resume or inspect it |
| `decision` | `yes`, `no`, or `uncertain` when confidence is below 0.8 |
| `reason` | The agent's closing summary, not Jev's explanation |
| `evidence` | The evidence the agent sent to Jev |
| `choice` | Jev's pick, `yes` or `no`, regardless of confidence |
| `confidence` | Jev's confidence in `choice`, from 0 to 1 |
| `probabilities` | Jev's estimated probability for each option |
| `model`, `usage` | The Jev model and its input and output token counts |

A valid answer below 0.8 confidence is `uncertain`: the command still
prints JSON and exits 1. At or above 0.8, `decision` matches `choice`.

## Exit status

| Status | Meaning | Stdout |
| --- | --- | --- |
| 0 | `decision` is `yes` | JSON |
| 1 | `decision` is `no` or `uncertain` | JSON |
| 2 | A usage error, such as a missing or overlong question; also `ev decide --help` | Empty |
| 3 | No answer: the server, turn, or Jev failed, or the session supplied no answer, multiple answers, another question, a code-mode call to a Jev tool, or an answer from another Jev tool | Empty |

A script that must distinguish a negative verdict from failure to decide
checks for status 1 versus 3. The output and exit mapping live in `App::judge`
in [app.rs](../crates/ev-cli/src/app.rs).

## Pitfalls and invariants

The agent is told not to change files, but that instruction does not
enforce read-only access. A verdict is not proof or permission to perform
an action.

As with [Scripting with ev ask](getting-started.md#scripting-with-ev-ask), no
person attends the session. With `--permissions ask`, approval requests are
refused. Any question the agent asks a person gets a blank answer. Write a
question that the agent can investigate without human input. If a gate
returns no answer, inspect standard error and the session before treating
it as a negative verdict.

When the session gets no answer from the `decide` tool, the error can tell
you to enable the Decisions role even when it is enabled. This is a bug.
To check setup, query the `goals` capability (step 4 of
[Setup over HTTP](#setup-over-http)), then read the command's standard
error for the failed call or the agent's explanation. `Transcript::record`
and `Transcript::judgment` in [judge.rs](../crates/ev-cli/src/judge.rs) and
`follow_turn` in [app.rs](../crates/ev-cli/src/app.rs) implement this error
path.

`decide` in [audit.rs](../crates/ev-provider/src/audit.rs) sends the external
request. Tool attachment and budget claims live in
[runtime.rs](../crates/ev-session/src/runtime.rs); the shared rolling quota
lives in [background.rs](../crates/ev-session/src/background.rs).
