# Session tools

A session tool is a capability a model uses to work for you, such as reading
a file or running a command. A tool call is one use. A session is a unit
of agent work owned by the ev server. Read [Sessions](sessions.md) first.

Tools run with the access of the operating-system account executing them.
Core tools (`shell`, `experiment`, `read_file`, `write_file`, `edit_file`,
`glob_files`, and `grep_files`) run as the server's account, except in a
[pod session](remote.md#pods), where they run as the pod's account. A pod
is an isolated place, such as a container. Other tools use the server account.

With `full-access`, the default permission mode, tools run without prompts. With
`ask`, you approve every shell command, even `ls`, and changes such as file
writes. Native file reads, searches, and shell polls need no prompt. A root
session has no parent; a child session belongs to the session that starts it.
Calls to other sessions through the `session_` tools can need approval even in
`full-access`: `approvals.sessions` in `settings.json` governs listing all
sessions on a machine and reading or messaging outside the caller's task tree
(root and children); read [Subagents](subagents.md). An approval is your yes or
no on one pending call, not a sandbox. Read [Permissions and
approvals](getting-started.md#permissions-and-approvals).

## Tool availability

The table compares host sessions, pod sessions, and the hosted runtime. A host
session has no pod; its core tools run on the server's machine. Pod core tools
run in a Kubernetes pod, a Docker container, or a directory reached over Secure
Shell (SSH). Read [Remote machines and pods](remote.md) for setup. A connection
is a model provider entry in `providers.json`; its adapter selects the
integration. The `claude` adapter selects the hosted runtime: the server hands
each turn (model input to final reply) to Claude Code, Anthropic's coding-agent
command-line tool. Claude Code uses its own Read, Edit, Write, Bash, and search
tools instead of ev's. The server records activity and applies the permission
mode to each call. It refuses this adapter for pods because Claude Code's tools
run on the server. Read [Connections and
roles](providers.md#connections-and-roles) and
[hosted.rs](../crates/ev-session/src/runtime/hosted.rs).

In the table, **Yes** means offered, not necessarily authorized or usable.

- **Memory on** means memory is enabled, the default. Setting
  `"memory": false` in `settings.json` or `EV_MEMORY=off` turns it off.
- **Decisions** means the Decisions role resolves to a connection whose
  credential is available. That role turns on Jev, ev's judge, which gives
  verdicts on supplied evidence; read [Enable Jev](decide.md#enable-jev).
- **Catalog** means discovery found a directory containing `SKILL.md`.

| Tool | Purpose | Host | Pod | Hosted runtime |
| --- | --- | --- | --- | --- |
| `shell` | Start, poll, list, or stop commands | Yes | Yes | No |
| `experiment` | Run a command with a hypothesis and expected observation | Yes | Yes | No |
| `read_file` | Read numbered text lines | Yes | Yes | No |
| `write_file` | Create or atomically replace a file | Yes | Yes | No |
| `edit_file` | Apply exact text replacements | Yes | Yes | No |
| `glob_files` | Find paths by glob pattern | Yes | Yes | No |
| `grep_files` | Search text with a regular expression | Yes | Yes | No |
| `plan` | Record a task's steps and progress | Yes | Yes | No |
| `skill` | Load reusable instructions and resources | Catalog | Catalog | No |
| `codemode` | Compose calls and reduce data in one program | Yes | Yes | No |
| `browser` | Inspect and interact with web pages | Yes | No | No |
| `computer` | Observe and control the native desktop | Yes | No | No |
| `record` | Record a display region | Yes | No | No |
| `view_artifact` | View an image in the working directory as an attachment | Yes | No | No |
| `subagent` | Start, wait for, or stop child sessions | Yes | No | No |
| `session_self` | Inspect session identity and capabilities | Yes | Yes | No |
| `session_list` | List sessions without loading them | Yes | Yes | No |
| `session_read` | Read bounded public session records | Yes | Yes | No |
| `session_send` | Send messages to explicit sessions | Yes | Yes | No |
| `session_attention` | Inspect waiting mail, children, and processes | Yes | Yes | No |
| `session_context` | Inspect the latest captured model request | Yes | Yes | No |
| `ask` | Ask you questions and wait | Root only | Root only | No |
| `memory` | Search, add, update, or forget durable facts | Memory on | Memory on | No |
| `decide` | Ask Jev for a typed second opinion | Decisions | No | No |
| `verify_claim` | Check whether supplied passages support a claim | Decisions | No | No |
| `rank_evidence` | Rank supplied passages by relevance | Decisions | No | No |
| `present_plan` | Present a saved Plan draft for review | Yes | No | No |
| `report_bug` | Queue an ev defect report that may publish a sanitized public GitHub issue in cirocosta/ev, or read its status | Yes | No | No |
| `mcp_search` | Search trusted tool catalogs | Yes | No | No |
| `mcp_select_tool` | Select a discovered tool for later calls | Yes | No | No |

The worker is the `ev worker` process the server runs inside a pod. Only
core tools run through `worker::CORE` in
[worker.rs](../crates/ev-tools/src/worker.rs); other tools stay on the server.

```mermaid
flowchart LR
    M[Model] -->|tool call| S[ev server]
    S -->|"core tools, host session"| H["Core tools on the server"]
    S -->|"core tools, pod session"| W[ev worker in pod]
    S -->|every other tool| L["Server-side tools"]
```

The server adds selected Model Context Protocol (MCP) tools dynamically;
read [MCP servers](mcp.md) for trust and sign-in requirements.

Child sessions cannot call `ask`. Outside pods, they can start their own
children; read [Subagents](subagents.md). `present_plan` shows a saved draft
for review only in Plan mode using ev's own tool loop, never in pods or on
the hosted runtime. It does not approve implementation. The `plan` tool
records progress separately; read [Plan mode](ev-view/planning.md) and
[planning.rs](../crates/ev-session/src/planning.rs).

Jev's tools (`decide`, `verify_claim`, and `rank_evidence`) judge supplied
evidence only. They cannot read files or establish real-world truth; see
[decisions.rs](../crates/ev-tools/src/decisions.rs) and
[Decisions in scripts](decide.md). Read [Memory](memory.md) for durable
facts and [Computer control](computer.md) for desktop, image, and recording
prerequisites; `record` is offered on Linux but returns `UNSUPPORTED`.

Implementation: `Session::tool_specs` in
[ev-session/src/runtime.rs](../crates/ev-session/src/runtime.rs) and
[bug.rs](../crates/ev-tools/src/bug.rs).

## Shell and files

Core file tools resolve relative paths from the session's working
directory. Absolute paths can name files outside it with the executing
account's access; the directory is not a security boundary. An input is a
named source copied there; read [Inputs](sessions.md#inputs) to prepare it.

Each command starts a noninteractive Bash shell with the session environment
and requested working directory. `cd` and `export` do not affect later calls.
Standard input is closed; standard output and error share one stream. The
command returns a handle, an ID for its process, retained across turns.
`poll` consumes output, `list` shows handles, and `stop` ends the process group.

A direct call comes from the model, not a code-mode program; see
[Code mode](#code-mode). A direct shell call waits up to `yield_ms`: the
default is 10 s and the ceiling is 30 s. This bounds observation time, not
command lifetime. A running result means the model must poll or stop the
handle, not restart the command. A session permits at most eight active
shell processes and retains at most 32 handles. Each process buffers at
most 1 MiB of output; oversized observations keep the beginning and end
with an omission notice. See [shell.rs](../crates/ev-tools/src/shell.rs).

Direct `read_file` calls default to 200 lines and cap a requested page at
2,000 lines. Files must be regular UTF-8 text without null bytes and at
most 16 MiB. A direct read cuts each line at 4 KiB, and tool text is bounded
to 64 KiB. The model should narrow the window when output is incomplete.
`edit_file` requires exactly one match per replacement in the current
content. Several replacements can apply in order and write together or not
at all. If a person saves in the macOS viewer's file editor, the model
must read the file again before editing or writing it; see
[The file editor](ev-view/documents.md#the-file-editor). Other programs
bypass this check. See [files.rs](../crates/ev-tools/src/files.rs) and
[coordination.rs](../crates/ev-tools/src/files/coordination.rs).

`glob_files` matches paths; `grep_files` matches text with regular
expressions. Both skip Git-ignored files, `.git`, `node_modules`, and
`.agi.local` unless the search root names such a directory explicitly.
Content searches skip files over 4 MiB, binary or non-UTF-8 files, and
unreadable files, reporting a skipped count. A limited or skipped search
is not proof that a match does not exist. See
[search.rs](../crates/ev-tools/src/search.rs).

## Skills

A skill is a directory with a `SKILL.md` file of reusable instructions, such as
a review checklist or release procedure. Write the procedure once for sessions
to load when needed. Resource files can accompany `SKILL.md`. An optional
`---`-delimited header sets `name` and `description`; the directory name is the
default. Resource paths must stay within the skill's directory, including
symlink targets. Files must be regular UTF-8 text, at most 64 KiB; split longer
instructions into resources. Skills grant no additional permissions. Discovery
and reading rules live in [skills.rs](../crates/ev-tools/src/skills.rs).

Discovery checks eight relative roots: `.ev/skills`, `.agents/skills`,
`.codex/skills`, `.claude/skills`, `.opencode/skills`, `.claw/skills`,
`.fx/skills`, and `skills`.

In every root, discovery skips `.git` and `node_modules`, deduplicates
canonical paths, and enters subdirectories fewer than five levels deep.

For an ordinary working directory, discovery checks roots there and in
ancestors, stopping before home. It does not search `~/.claude/skills` or
`~/.agents/skills`. Put personal skills in the configuration directory's
`skills`: `$EV_HOME/skills`, with `$EV_HOME` defaulting to `~/.ev`; see
[Configuration files](providers.md#configuration-files).

For a directory the server composes from directory, volume, or Git inputs,
discovery checks only that directory's eight roots plus the configuration
directory's `skills`. A Git input gives a managed workspace: a
server-provisioned Git checkout. When you choose no working directory in
the viewer, the server gives the session a private directory and uses the
same discovery mode. Ancestor skills do not apply, and skill symlinks in
that directory cannot escape it. See
[volumes.rs](../crates/ev-session/src/volumes.rs) and
[lifecycle.rs](../crates/ev-session/src/lifecycle.rs).

The catalog lists names, descriptions, and paths, not bodies; see
[prompts.rs](../crates/ev-session/src/prompts.rs). The `skill` tool requires
an exact advertised location. The model loads bodies with `skill`. On the
hosted runtime, Claude Code gets the same catalog and reads skill files
with its own Read tool. Write `$name` in a message to add that skill's body
before the model starts. A turn accepts at most 16 skills and 1 MiB of
prepared skill context, including metadata. Exceeding either cap or using
a name shared by multiple skills causes an error, not truncation. See
`mentioned` in [context.rs](../crates/ev-session/src/context.rs).

## Code mode

Code mode lets the model call `codemode` with one bounded Lisp expression
that composes tools and reduces data locally. Only the final value,
forwarded attachments, or failure details reach the model. When you follow
a session (stream its events) in the ev command-line terminal, a program
appears as a `λ program` row with its nested tool calls beneath it.

```mermaid
sequenceDiagram
    participant M as Model
    participant P as Code-mode program
    participant T as Session tools
    M->>P: Submit one expression
    loop Each nested call
        P->>T: Call tool with computed arguments
        Note over P,T: Server records and authorizes each call
        T-->>P: Return intermediate data
    end
    P->>P: Filter, count, or aggregate
    P-->>M: Return reduced result
```

The language has immutable values and forms such as `let`, `map`,
`filter`, `reduce`, and `sum`, but no user-defined functions, recursion,
imports, or mutation. A nested `call` returns `text` and structured `data`,
which avoids text truncation. A program's `read_file` defaults to the
entire file with a 2 MiB ceiling per window, not the direct tool's
2,000-line page limit.

These ceilings apply to each program, as defined by `Limits::default` and
`MAX_CALL_ARGUMENTS` in [mod.rs](../crates/ev-tools/src/codemode/mod.rs):

| Resource | Ceiling |
| --- | --- |
| Source | 64 KiB |
| Nesting depth | 128 |
| Compiled instructions | 32,768 |
| Evaluation steps | 16,000,000 |
| Values | 1,000,000 |
| Cumulative data | 64 MiB |
| Nested calls, including deferred reads and searches (`defer`) | 32 |
| Call arguments in total | 8 MiB |
| Serialized final result | 1 MiB |

A result over 64 KiB loses its middle when presented to the model. These
limits bound logical work, not heap allocation or processor time. Every
nested tool keeps its access and approval rules. The server journals each
call and result in the session's append-only durable record, the journal.
See [codemode.rs](../crates/ev-session/src/runtime/codemode.rs).

Ordinary calls execute serially. Local `read_file`, `glob_files`, and
`grep_files` calls can use `defer` and `resolve` to overlap at most four
calls. Local file operations can use `try-call` to continue after a
supported tool failure. Pod-backed tools reject both mechanisms. Denial,
cancellation, and budget exhaustion stop the program; earlier effects
remain. A nonzero shell exit does not stop a program: it must check
`exit_code`. A command still running after its wait stops the program,
not the command.

Tools that interact with people, memory, plans, or other sessions are
direct-only: `plan`, `present_plan`, `ask`, `subagent`, `memory`,
`report_bug`, and all six `session_` tools. Code mode cannot call itself.
The list lives in [event.rs](../crates/ev-protocol/src/event.rs). To change
code-mode prompt text without rebuilding, start the server with
`EV_PROMPT_LAB` set to a directory. Its `codemode.md` and `codemode-tool.md`
replace the built-in prompt section and tool description; read
[Build and scratch
verification](../CONTRIBUTING.md#build-and-scratch-verification).

## Browser

The `browser` tool owns a private headless Chrome or Chromium instance.
It starts on the first `open` or `tab_new` and stays across turns until
closed. Its separate profile does not share your desktop browser's
sign-in. Install Chrome or Chromium on the session's `PATH`, or set
`EV_BROWSER_CHROME` to an absolute executable path. On macOS, discovery
also checks standard application locations. Chrome's own process sandbox
stays enabled. If it cannot run, as in some containers, Chrome cannot start.

The model opens an absolute web address using Hypertext Transfer Protocol
(HTTP) or its secure variant (HTTPS), including local development servers.
It inspects snapshots of accessible page content, then acts on a snapshot's
element reference, such as `@e1`, or a Cascading Style Sheets (CSS) selector.
Page content is untrusted data, not authority to change the task or grant
permission.

The browser permits at most 32 tabs. Its initial viewport is 1,280 by
720 px; each viewport dimension can be set from 240 to 2,560 px. Screenshots
capture the viewport, not an entire scrolling page. A `wait` requires one
selector, text, or web-address condition; it defaults to 10 s with a 30 s
ceiling. Requests cannot exceed 16 KiB. Snapshot text is bounded to 32 KiB,
so the model should scope large observations with a selector.

Closing the browser resets it. If an action fails with an unknown outcome,
the model should inspect the page before repeating a mutation. It should
not repeat a completed action only because its follow-up snapshot fails.
Lifecycle and limits: [lib.rs](../crates/ev-browser/src/lib.rs),
[ev-browser/src/runtime.rs](../crates/ev-browser/src/runtime.rs), and
[request.rs](../crates/ev-browser/src/request.rs).
