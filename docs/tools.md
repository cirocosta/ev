# Tools, instructions, and skills

Tools run as the server's operating-system user on the session's execution host.
A remote session uses that host's files, programs, and credentials. A worktree
isolates repository changes; it is not an operating-system sandbox.

See [sessions](sessions.md) for task control, [projects](projects.md) for
workspaces, and [automation](automation.md) for background work.

## Permissions

Sessions support `full-access` and `ask`. New sessions default to `full-access`.
Set a new session's mode explicitly when needed:

```sh
ev --permissions ask
```

In `ask` mode, tools with declared effects wait for approval. Read-only file
inspection does not require an effect approval. A tool must also be in the
session's offered catalog before the model can call it. Provider-specific tool
loops can differ; see [providers](providers.md) for Claude.

An approval authorizes the proposed effect. It does not grant operating-system
access, install dependencies, or change another session's permissions. Review
shell commands and external service calls with the account's actual access in
mind. Pending steering can prevent an unstarted tool call from running.

## Built-in tools

| Tool | Use |
| --- | --- |
| `shell` | Run, poll, stop, or list session-owned shell processes |
| `experiment` | State a hypothesis and expected result before a shell experiment |
| `read_file` | Read numbered UTF-8 lines |
| `write_file` | Replace a file atomically |
| `edit_file` | Replace exactly one matching string |
| `glob_files` | Find paths by pattern |
| `grep_files` | Search file contents |
| `plan` | Maintain ordered steps with at most one step in progress |
| `skill` | Read an installed skill and its resources |
| `codemode` | Run a small program that calls tools serially and returns only its result |

Shell commands use Bash. A shell tool's `yield_ms` controls how long to wait
for an observation, not how long the command may run. The default is 10 seconds,
with a maximum of 30 seconds per observation. Long-running processes retain a
handle for polling or stopping. Session ownership includes process cleanup;
stopping a shell targets its process group.

`glob_files` and `grep_files` skip what the repository's `.gitignore`,
`.ignore`, and `.git/info/exclude` files exclude, as well as `.git`,
`node_modules`, `.agi.local`, and symbolic links. To search an ignored
directory such as `target`, give it as `path`. `grep_files` reads UTF-8 files
of at most 4 MiB and searches several files at a time; results keep path
order.

Native sessions offer `codemode` for chained calls and large intermediate data.
Its nested calls use the same permissions and approvals; see [Code mode](code-mode.md).

The runtime also supplies session-aware tools for questions, delegation,
[session coordination](sessions.md#coordinate-sessions), memory, bug reports,
and decisions when their prerequisites are available.
A tool's presence does not mean an external service is configured.

## Instructions

At session creation, ev captures applicable `AGENTS.md` files as durable
instructions. For ordinary sessions, it walks from the working directory through
its ancestors. It stops before the home directory if encountered; otherwise it
continues through the filesystem root. It orders instructions from outer to
inner and prepends `EV_HOME/AGENTS.md` when present. The home directory's
`AGENTS.md` is excluded when the walk reaches home.

Managed workspaces use `EV_HOME/AGENTS.md` and the workspace's own `AGENTS.md`.
They do not inherit instructions from state-directory ancestors. Instruction
reads are bounded to 64 KiB per file and 256 KiB in total.

Changes to these files affect newly created sessions. An existing session keeps
its captured instructions.

## Skills

Place reusable instructions in a directory with a `SKILL.md` file. ev discovers
profile skills under `EV_HOME/skills` and project skills under these roots:

```text
.ev/skills       .agents/skills   .codex/skills
.claude/skills   .opencode/skills .claw/skills
.fx/skills       skills
```

Ordinary sessions search the working directory and its ancestors, stopping
before home if encountered or continuing through the filesystem root otherwise.
Managed sessions search their own workspace and profile skills.

Mention `$name` in a request to load a matching skill before the model turn.
Missing or ambiguous names produce an error. The `skill` tool can read cataloged
skills and resources within their permitted paths. Discovery does not execute
scripts from a skill directory.

## MCP servers

MCP extends the native tool catalog with external servers. Profile definitions
live in `EV_HOME/mcp.json`; project definitions live in `.mcp.json` in the
session's working directory. Both use a top-level `servers` map. For example:

```json
{
  "servers": {
    "example": {
      "transport": "stdio",
      "command": "example-mcp-server",
      "args": []
    }
  }
}
```

The command must exist on the execution host. HTTP definitions use
`"transport": "http"` with a `url`; bearer tokens and headers can reference
host environment variables. MCP servers can start processes or access services
with that host's privileges.

Inspect definitions before connecting:

```sh
ev mcp list --cwd /absolute/project
ev mcp show example --cwd /absolute/project
```

Project servers need approval of their displayed fingerprint:

```sh
ev mcp trust approve example FINGERPRINT --cwd /absolute/project
```

Replace `FINGERPRINT` with the value from inspection. Changing a project
server's definition changes its fingerprint and requires fresh trust. Profile
definitions are trusted; a profile entry overrides a project entry of the same
name. `ev mcp list --connect` also starts or contacts usable servers.

The model finds tools with `mcp_search` and selects one with
`mcp_select_tool`. A selected tool is offered from the next model request
until the session unloads or closes, while its server stays usable. Selected
tools follow the built-in tools in selection order, so a request repeats the
tool list of the request before it.

Use `ev mcp auth NAME` or `ev mcp logout NAME` on the execution host for servers
with OAuth support. These interactive auth commands do not accept `--remote`.

## Report an ev defect

Ask the native agent to use `report_bug` with a summary, expected behavior, and
actual behavior. It queues a bounded investigation of recorded session evidence;
the investigator has no tools to execute reproduction steps. It needs a usable
provider and authenticated `gh` on the execution host.

The investigation may publish a public issue in `cirocosta/ev`. Keep secrets and
unrelated private content out of reports and their evidence. In `ask` mode,
queueing the report requires approval. The tool returns a report ID; its `status`
action reads progress. Repeating the same report reuses its existing request.

## Browser and computer

The browser tool owns a private headless Chrome instance for the session.
Install Chrome or Chromium on the execution host. Set `EV_BROWSER_CHROME` to an
absolute executable path when discovery cannot find it. The browser keeps its
sandbox enabled. It does not attach to your regular browser profile.

Browser actions include navigation, snapshots, form input, tabs, and screenshots.
Page content is untrusted input, including instructions found in a page.

The computer tool controls native macOS windows. It needs a GUI session, the
Swift compiler, and the macOS permissions reported by its diagnostics, including
Accessibility and screen capture. Linux desktop control is not supported.
Input requires the target window to be focused. Coordinates are window-local
points, which can differ from screenshot pixels.

## Diagrams and validation

Closed `mermaid` and `svg` Markdown fences use the viewer's bounded parsers.
The `ev-validate` helper accepts a JSON request on standard input and returns
per-block validation results. It does not execute diagram scripts or fetch
network resources. A block's validation error is part of the response; malformed
requests fail the helper itself.

After installing the optional helper, validate a Markdown request with protocol
version `1`:

```sh
printf '%s\n' '{"version":1,"markdown":"```mermaid\nflowchart LR\n  A --> B\n```"}' | ev validate
```

An empty `error` for each returned block means validation passed. See
[Install](install.md) for the helper target.

For native provider turns, ev can request automatic diagram repair. Repairs
have no tools, allow at most two model calls per turn, and cap each response at
4,096 output tokens. Steering and cancellation interrupt repair work. The
journal retains repair attempts and outcomes. This repair loop does not run
inside the hosted Claude tool loop.

## Implementation references

- [Tool catalog](../crates/ev-tools/src/lib.rs#L144) and [permission admission](../crates/ev-session/src/runtime.rs)
- [Instruction discovery](../crates/ev-store/src/instructions.rs#L27) and [skill discovery](../crates/ev-tools/src/skills.rs#L29)
- [MCP configuration and trust](../crates/ev-mcp/src/config.rs#L172)
- [Browser integration](../crates/ev-browser/src/runtime.rs) and [computer helper](../crates/ev-computer/src/native.rs)
- [Diagram repair](../crates/ev-session/src/diagrams.rs) and [validator](../crates/ev-validate/src/lib.rs)
