# Instructions, skills, and MCP

Instructions guide the model. Skills supply reusable procedures. Model Context
Protocol (MCP) servers add external tools to ev's native agent loop.
All are read on the machine executing the session.

## Instructions and skills

ev reads personal `$EV_HOME/AGENTS.md` and project `AGENTS.md` files. Personal
skills live under `$EV_HOME/skills`, defaulting to `~/.ev/skills`. Project skills
can live under `.ev/skills` or `skills`. Discovery also recognizes
`.agents/skills`, `.codex/skills`, `.claude/skills`, `.gx/skills`,
`.opencode/skills`, `.claw/skills`, and `.fx/skills`.

Ordinary directory sessions search ancestors below the server user's home.
Managed project discovery stops at the recorded workspace root. Only ev's
personal directory is searched for personal skills.

For example, create `.ev/skills/review/SKILL.md`:

```markdown
---
name: review
description: Review changed code for correctness and missing tests.
---
Read the diff and its callers. Report concrete defects with file paths
and line numbers. Run relevant tests before making a claim.
```

Start a new session to discover the skill, then request it explicitly:

```sh
ev ask 'Use $review to check the current diff'
```

Single quotes prevent your shell from expanding `$review`. The model sees
skill names, descriptions, and exact paths and can load them with the `skill`
tool. For duplicate names, specify the advertised path.

Metadata is optional; the directory name supplies a fallback. Skill files must
be regular UTF-8 text up to 64 KiB. Discovery is depth-bounded and skips `.git`,
`node_modules`, and nested directory symlinks. At most 16 explicit skills and
1 MiB of explicit skill context can load per turn. Loaded text enters session
history and provider context. Review skills as instructions that can affect
what the model attempts; they do not bypass permissions.

## Add an MCP server

Run MCP setup locally on the executing machine. ev supports stdio and
Streamable HTTP transports. Install any required server executable first.
For a stdio server, save a single definition such as:

```json
{
  "transport": "stdio",
  "command": "/absolute/path/to/mcp-server",
  "args": [],
  "env": {}
}
```

Replace the executable path and save the file as `/tmp/ev-mcp-server.json`:

```sh
ev mcp add local /tmp/ev-mcp-server.json
ev mcp list
ev mcp list --connect
```

`add` reads one definition, not a `servers` envelope. `list` reads redacted
metadata without connecting; `--connect` explicitly probes authorized servers.
Trusted stdio discovery can start code without an individual tool-call approval.

Definitions are saved in `$EV_HOME/mcp.json` with this envelope:

```json
{
  "servers": {
    "service": {
      "transport": "http",
      "url": "https://mcp.example.com/mcp",
      "bearer_env": "SERVICE_MCP_TOKEN"
    }
  }
}
```

The URL above is a placeholder. Replace it with the endpoint supplied by your
MCP service. HTTP requires HTTPS except loopback HTTP. Use `bearer_env` or
`header_env` for secrets in the executing server's environment; literal
credential headers are rejected. Noncredential headers use `headers`.
ev does not expand shell expressions inside config strings.

For OAuth, a definition can contain `"oauth": {}` or the service's required
client/issuer settings. Then run `ev mcp auth NAME`. Open its printed sign-in URL.
If the browser runs on another machine, paste the final loopback redirect URL
into the waiting terminal. ev stores its own private tokens under
`$EV_HOME/mcp-auth/`; tool calls never start interactive login.

## Trust a project definition

A `.mcp.json` in the exact session directory uses the same `servers` envelope.
Profile definitions override project entries with the same name. Project entries
require explicit trust tied to the canonical directory and configuration:

```sh
ev mcp list --cwd /absolute/path/to/project
ev mcp show NAME --cwd /absolute/path/to/project
ev mcp trust approve NAME REVIEWED_FINGERPRINT --cwd /absolute/path/to/project
```

Replace `NAME` and `REVIEWED_FINGERPRINT` with the inspected entry's values.
Review the command, environment, and destination first. Editing its definition
requires new trust. `trust reject` revokes it using the current fingerprint.
Trusting a definition does not freeze the executable or script it names.

In `ask` mode, every MCP call requires effect approval, even if the MCP server
labels it read-only. `full-access` bypasses individual approvals. Trust and
credentials are rechecked before execution.

## Use and manage tools

Ask the model for the task and service. It searches with `mcp_search`, selects
schemas with `mcp_select_tool`, then calls the selected tools. Selection lasts
for that turn; a child must discover its own tools.

Use `ev mcp show NAME`, `remove NAME`, `enable NAME`, or `disable NAME` to manage
profile entries. `ev mcp logout NAME` removes ev's stored login, not the
provider's grant. Keep manually edited profile files private, mode `0600`.

`--remote NAME` supports only redacted listing. Probes, edits, trust decisions,
and authentication require local access on the executing machine; use a terminal
there, including over SSH. No viewer configuration or login UI is provided.

Results and descriptions are untrusted data. Text and structured JSON enter
session history; large results are truncated. Nontext results are unsupported.
A failed or interrupted call can have an unknown remote outcome; inspect the
service before retrying. ev does not automatically replay an interrupted effect.

MCP support covers tools, not resources, prompts, sampling, elicitation, or
legacy SSE transport. Streamable HTTP can use SSE framing. External runtimes
such as Claude Code do not use ev's MCP configuration.
