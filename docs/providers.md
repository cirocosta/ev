# Providers

A provider connection selects how a machine runs model work. Configure it on
the machine that executes the session; a remote client does not supply that
machine's credentials.

## Connect a provider

Open **Settings > Providers** locally on the executing machine. Choose a
connection, configure its credentials, and save. Connections have stable IDs
used by the CLI and display names used by the viewer.

| Connection or adapter | Execution | Credentials |
| --- | --- | --- |
| `codex` | ev's agent loop and tools | Codex subscription login |
| `ai-model-router` | ev's loop through Chat Completions | Router API key and network access |
| `openrouter` | ev's loop through Chat Completions | OpenRouter API key |
| Chat Completions | ev's loop at a configured endpoint | Saved API key |
| `claude` | External Claude Code CLI and its tools | Claude CLI login |
| Typesafe | Jev decision tools and completion audits | Typesafe API key |

For a custom Chat Completions connection, provide a base URL and model IDs.
The URL must be HTTPS, except loopback HTTP. It cannot contain credentials,
a query, or a fragment. Only this adapter accepts a custom base URL.

Provider connection and credential changes require local access on the executing
machine. Defaults can be edited remotely by selecting that machine in
**Settings > Defaults**.

## Credentials

For Codex, run `codex login`. ev reads `$CODEX_HOME/auth.json`, defaulting to
`~/.codex/auth.json`. Its own `$EV_HOME/codex-auth.json` takes precedence when
present. ev can refresh its own token; it does not write the Codex CLI's file.
API keys do not replace this subscription login.

For Claude Code, install `claude` and run `claude auth login` on the executing
machine. Use `claude auth status` there to inspect the login.

Save API keys through **Providers**. The built-in Router and OpenRouter
connections also accept `AI_MODEL_ROUTER_KEY` and `OPENROUTER_API_KEY` from the
server environment through their `auto` credential source. Custom connections
need their own saved key. An explicit key or logged-out selection does not
silently fall back to an environment credential.

Credentials are bound to the connection adapter and destination. After changing
an endpoint, select credentials again if ev reports a mismatch. Never put keys
in base URLs, prompts, or project settings.

## Assign defaults

**Settings > Defaults** selects a provider for each role:

| Role | Work performed | Initial configuration |
| --- | --- | --- |
| Work | New sessions, subagents, workflows | Codex, `gpt-6.1-sol`, low effort |
| Background | Companion summaries and memory consolidation | Codex, `gpt-6-luna`, 60 calls/hour |
| Decisions | [Decision tools](decisions.md), completion audits, and goal checks | Typesafe, disabled, 20 calls/hour |
| Realtime | Spoken conversation | Codex subscription, enabled |
| Dictation | Speech inserted into the message draft | Codex subscription, enabled |

Work must stay enabled. Other roles require a compatible adapter. Saved changes
apply to new work without restarting the server; existing sessions retain their
provider and model. Environment overrides are shown separately and do not
rewrite saved selections. See [configuration](configuration.md#environment).

## Select a session provider

```sh
ev --provider codex --model gpt-6.1-sol --effort low
ev --provider claude --model opus
ev --provider openrouter --model YOUR_MODEL_ID
```

Replace `YOUR_MODEL_ID` with a tool-capable model available through your
connection. In a session, use `/provider NAME [MODEL]`, `/model NAME`, or
`/effort LEVEL`. `/model` lists suggestions for the current provider.
Chat Completions providers choose their own reasoning behavior; ev does not
forward `--effort` to them.

## Provider differences

Native providers use ev's files, shell processes, approvals, memory, planning,
subagents, browser, MCP, [Lisp code mode](code-mode.md), and automatic context compaction. Tool availability can
also depend on platform and installed prerequisites. Provider-specific replay
data stays private in the session journal and is reused only with a matching
provider/model. Treat those logs as sensitive.

Claude Code runs a fresh process for each turn from the recorded conversation.
ev records text, calls, results, and usage, and mediates approval. In `ask` mode,
every Claude tool call asks, including reads. Interrupting stops its process
group.

Claude uses its own tools. Its edits do not appear in ev's change history, and
it does not use ev's memory, background-shell, or subagent tools. Custom Claude
hooks, MCP servers, and other customizations are disabled; ev supplies project
instructions, skills, and an approval hook. Claude's own subagents are disabled.
ev does not compact Claude conversations. When its bounded replay history is
too large, start a new session.

For voice and dictation, the Codex subscription requirement applies even when
the coding session uses another provider. See [voice](voice.md).

## Files

Nonsecret connections and role assignments are stored in
`$EV_HOME/providers.json`. Credentials use separate private files, including
`provider-CONNECTION_ID-auth.json`. Prefer Settings for edits so validation and
credential binding stay consistent. `$EV_HOME` defaults to `~/.ev`.
