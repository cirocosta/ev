# Session tools

Ask for an outcome and give the model a boundary. For example, from
this checkout run the following after [setting up a provider](quickstart.md).

```sh
ev ask 'Read Cargo.toml. List the default workspace members. Do not edit files.'
```

Use `ev show --transcript --last 1 last` to see which tools ran.
Availability depends on the server, session, model adapter and
configuration. The Claude adapter runs Claude Code's tool loop.
ev mediates its permissions and records the results. The native tool
names below apply to the ev tool loop.

Tools run on the executing machine as the server user. The working
directory resolves relative paths. It does not confine a shell or file
tool. Use an isolated OS account or VM for untrusted work.

## Files and commands

| Task | Tool | Check |
| --- | --- | --- |
| List paths | `glob_files` | Use `pattern`, for example `crates/*/Cargo.toml`. |
| Find text | `grep_files` | Use `query` for a regular expression and `include` for a file filter. |
| Read text | `read_file` | `start_line` starts at 1. `line_count` defaults to 200 and caps at 2,000. Continue at the `next start_line` in the last line. |
| Change text | `edit_file` | Read first. Each replacement needs one exact match. A batch applies in order. |
| Write a file | `write_file` | Creates parents and can replace the whole file. |
| Run Bash | `shell` | Inspect `running`, `id`, `output` and `exit_code`. |
| Test a hypothesis | `experiment` | Supply `hypothesis`, `expected` and `command`. Compare the observation with the prediction. |

Inspect the local Lisp argument schemas without executing a tool.
The Lisp version of `read_file` has different line limits.

```sh
ev lisp tools
ev lisp tools grep_files
ev lisp tools read_file | jq '.properties.line_count'
```

The [Lisp guide](lisp.md) shows how to combine these tools in one
program. A Lisp read defaults to the whole file and can exceed 2,000
lines. `ev lisp` runs on the CLI machine, with no session. Inside a
session the `codemode` tool runs on the server. Each nested call still
passes the tool checks. To [overlap file reads](lisp.md#overlap-reads-in-a-session),
use `defer` and `resolve`.

### Follow a process

A short wait can return a running shell. Use the same handle to poll
for new output or stop it. Starting the command again can repeat writes.
These are `shell` arguments for a model in a session. Substitute the
returned handle for `sh1`.

```json
{"command":"cargo test --locked -p ev-lisp","yield_ms":500}
```

```json
{"action":"poll","id":"sh1","yield_ms":5000}
```

Poll until `running` is false, then check `exit_code`. Each response
contains only new output. A running command can report zero bytes.
To count original bytes in the [journal](http-api.md), sum
`message.facts.shell.output_bytes` for the run and its polls or stops.
Add `output_bytes` from each matching row in a grouped wait. These
counts include bytes lost to clipping or character replacement.

To collect several known handles together, use one `wait` call,
including in Code Mode:

```json
{"action":"wait","ids":["sh1","sh2"],"until":"all","yield_ms":30000}
```

Pass one to four distinct handles. `all` is the default and only mode.
The wait uses one deadline for command exit and output-reader completion.
It returns `complete` and `results` in input order, even on timeout.
`complete` means no listed command or output reader is still pending,
not that the commands succeeded. Check each `exit_code` and `output_end`
(`pending`, `eof`, or `aborted`). No command is stopped.

Each row consumes unread output, like `poll`. If `truncated` is true,
clipped bytes will not appear in a later poll. The aggregate reply keeps
every status row even when it clips output. The displayed reply fits
64 KiB. In Code Mode the structured result fits 2 MiB after JSON escaping.
Check each row's `truncated` flag in the result you use. An invalid or busy
handle, or cancellation before collection, leaves the buffers untouched.

`{"action":"list"}` lists handles. A new assistant chapter inherits
only the handles still running at handoff. Keep the chapter prefix
when polling one, for example `1:sh2` for a shell from chapter 1.
Closing the process does not undo effects already visible
outside ev.

Keep test names on stdout or stderr and preserve the runner's exit
status. For a Bash pipeline use `set -o pipefail`. A summary needs
recognizable, complete output from the initial call. Check the exit
code and full output when polling or when the summary is absent.

### Tool-run labels

A model can send commentary before calling tools. The journal records
an assistant message with `phase` set to `commentary`. A viewer can
use that text to label the group of calls. Inspect the results to see
which calls actually completed. Commentary describes intent.

### Attachments

A pasted image belongs to the session. When ev offers `save_attachment`,
the model sees references next to delivered human inputs in its request,
even if it cannot see the pixels. For an older input still in the
conversation projection, look up its reference in `session_context`
under `messages`. Use `save_attachment` with a new relative path and
an existing parent.
Use the returned path. The MIME type can determine the extension.
`view_artifact` can show a still image from a workspace or attachment.

## Plans, questions and delegation

| Need | Tool |
| --- | --- |
| Show progress | `plan` records a checklist. |
| Ask for review in Plan mode | `present_plan` presents the proposal. |
| Wait for a decision | `ask` pauses the turn for a reply. |
| Keep working while the person decides | `ask_async` posts a [question card](scripting.md#reply-to-a-card). |
| Give a worker a bounded task | `subagent` starts or follows a child session. |

When a turn ends with `done`, ev finishes the active step in the
last successful checklist from that turn. Pending steps stay open.

A child has its own conversation. Specify the directory, work, allowed
changes and evidence to return. Two workers in the same directory share
files and Git state. Inspect the worker's output before relying on it.

## Skills

Put project instructions in `.ev/skills/NAME/SKILL.md`. For a personal
skill use `$EV_HOME/skills/NAME/SKILL.md`. Start a new session to pick up
a changed catalog. A minimal file looks like this.

```markdown
---
name: check-lisp
description: Run the ev Lisp unit tests after compiler changes.
---

Run `cargo test --locked -p ev-lisp` at the repository root.
Report the first failing program and its diagnostic.
```

Discovery also checks `.agents/skills`, `.codex/skills` and
`.claude/skills`. A session volume limits discovery to its own tree.
A skill gives instructions. It cannot authorize a write or add a tool.

The server installs [default skills](../crates/ev-server/skills) for
commits and pull requests. It updates unmodified copies at startup
and preserves local edits and deletions.

## MCP servers

`ev mcp list` shows the catalog. Use `ev mcp list --connect` to test
connections. A probe can start configured processes.

Store personal definitions in a private `$EV_HOME/mcp.json` file and
project definitions in `.mcp.json` in the working directory. Both use
a `servers` map. A personal definition wins a name collision.

```json
{
  "servers": {
    "inventory": {
      "transport": "stdio",
      "command": "/absolute/path/to/inventory-server",
      "args": []
    }
  }
}
```

For `ev mcp add inventory FILE`, put only the inner definition in
`FILE`. Inspect a project definition with `ev mcp show inventory`.
Approve only the fingerprint you reviewed on the executing machine
with `ev mcp trust approve inventory FINGERPRINT`. A changed definition
needs a new decision. Use `ev help mcp` for authentication and removal.

In a session, `mcp_search` finds tools. `mcp_select_tool` selects one
or several by name for the next model request. Inspect the advertised
schema before calling them. The model also sees PNG, JPEG and GIF images
that a tool returns, such as a screenshot.

### Built-in GitHub tools

Check the [server account and repository list](github.md#use-your-own-account).
Set `server` to `ev_github` in `mcp_search` to search the built-in
service. For example, select `get_issue` with these `mcp_select_tool`
arguments.

```json
{"server":"ev_github","tool":"get_issue"}
```

Independent calls to `get_discussion_page`, `get_body`, `list_issues`,
`list_pull_requests`, `search_issues`, `list_labels`, `get_issue`,
`get_pull_request`, `list_pull_files`, `get_checks` and `get_job_log`
can overlap. `watch_pull_request` waits separately. Writes,
`get_operation` and external MCP calls stay out of these batches.
Use the full name, such as `mcp__ev_github__get_issue`, in a Lisp
[map over issue numbers](lisp.md#overlap-reads-in-a-session).

## Browser and desktop

`browser` runs a private headless Chrome instance on the server.
Use `computer` to interact with an existing window on the executing
machine. Native input affects the shared desktop.

1. Run `diagnostics` and inspect the available capabilities.
2. Identify the window. Read its controls and use an action it offers.
3. Verify the result with a new observation. Get a fresh reference if
   the previous one went stale. After an uncertain click or keystroke,
   inspect the window before trying again.

On macOS the runtime may need Accessibility and Screen Recording.
Linux desktop control needs an attached X11 display and an accessibility
bus. See the [request schema](../crates/ev-computer/src/desktop/request.rs)
for exact field types and bounds.

## Operations

Every action accepts `timeout_ms` (default 10,000, maximum 30,000).

| Purpose | Action | Required fields | Optional fields |
| --- | --- | --- | --- |
| Check setup | `diagnostics` | | |
| List windows | `windows` | | |
| Wait for a window | `wait_window` | `app`, `title`, `pid`, `app_path`, or `newer_than` | `match` |
| Read a control tree | `snapshot` | `window` | `root`, `mode`, `depth`, `child_offset`, `max_nodes`, `projection` |
| Search controls | `find` | `window`, `role` or `name` | `root`, `match`, `state`, `depth`, `max_nodes`, `projection` |
| Wait for a control | `wait` | `window`, `role` or `name` | same as `find` |
| Wait on one control | `wait` | `ref` | `value`, `match`, `state` |
| Read one control | `get` | `ref` | |
| Activate | `click`, `context_menu` | `ref` | |
| Change state | `toggle`, `check`, `uncheck`, `select`, `expand`, `collapse` | `ref` | |
| Replace the selection or insert text | `type` | `ref`, `text` | |
| Replace the whole value | `set_value` | `ref`, `text` (empty clears) | |
| Scroll a control | `scroll` | `ref`, `direction` | `steps` |
| Bring a control into view | `scroll_into_view` | `ref` | |
| Change focus | `focus_element` | `ref` | |
| Change focus | `focus_window` | `window` | |
| Start an application | `launch` | `app` | |
| Close | `close_app` | `window` | |
| Capture pixels | `screenshot` | | `window` |
| Send a key chord | `press` | `key` | `window` |
| Click at a point | `physical_click` | `x`, `y`, `space` | `window`, `button`, `count` |
| Drag along points | `physical_drag` | `window`, `space`, `points` | `unverified_drop` |
| Scroll at a point | `physical_scroll` | `x`, `y`, `space`, `direction` | `window`, `steps` |
| Type into the focus | `physical_type` | `text` | `window` |
| Release stuck input | `release_input` | | |

Native support varies by platform and control. For pixel input, check
the screenshot scale. Window coordinates start at the top left.
`physical_drag` uses window space. `release_input` can release keys or
buttons a person is holding. Reserve it for failed physical input.

On Linux, `windows` can return `complete: false` and `unread_pids` if an
app is busy or its windows change during the scan. A missing window may
still be open. `wait_window` with `newer_than` excludes all windows from
processes the earlier listing could not read. Retry `windows` before
launching the app if you need to identify its new windows.

### Record the screen

On macOS, the separate `record` tool takes a `region` in points on the
main display and a `duration` in seconds (1 to 24). The origin is the
top left. Check the region for private content before recording.

```json
{"region":{"x":80,"y":120,"width":640,"height":480},"duration":5}
```

The tool saves the capture under
`.ev.local/computer-recordings/`. The file stays on disk. Check what it
shows and whether Git ignores it before sharing any evidence. Container
frame rate alone cannot measure display pacing.

## Decisions

Enable the Decisions role with a Typesafe credential in Settings >
Defaults on the server. This sends evidence to the configured provider.
Use `ev decide` for a yes or no question and capture its exit status.

```sh
status=0
answer=$(ev decide 'Does this change add a regression test?') || status=$?
case "$status" in
    0) printf '%s\n' yes ;;
    1) printf '%s\n' "$answer" | jq -r .reason ;;
    *) printf 'No verdict (exit %s)\n' "$status" >&2 ;;
esac
```

Exit 1 means no or uncertain. A failed decision (exit 3) gives no
verdict. Check the role, credential and hourly budget.

## Bug reports

`report_bug` can publish a GitHub issue in `cirocosta/ev` with the
server's credential. Omit private data. Keep the report ID and check
`action: "status"` if the outcome is unclear. A `publication_unknown`
result needs reconciliation before any new submission.
