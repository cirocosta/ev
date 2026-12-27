# Session tools

The model calls tools to inspect files, run commands, and use configured
integrations during a turn. The server checks each call and records its
result in the journal. Ask for the work you want; you don't need to pick
the tool.

## Tool availability

| Task | Tools and limits |
| --- | --- |
| Inspect or change workspace files | `read_file`, `glob_files`, `grep_files`, `write_file`, `edit_file`, and `save_attachment`. The text tools use UTF-8. |
| Run and monitor commands | `shell` runs Bash. Poll, list, or stop background processes through the same tool. `experiment` records a hypothesis with its command. |
| Plan or ask | `plan` updates the task checklist; `present_plan` asks for approval of a draft. `ask` waits; `ask_async` posts a durable card and continues. Child sessions do not ask the reader directly. |
| Coordinate sessions | `session_*` and `subagent` use the existing [session and delegation rules](sessions.md). |
| See or act on a UI | `browser` runs private headless Chrome; `computer` uses the native desktop. `record` captures video on macOS. `view_artifact` reads a still image. |
| Use configured integrations | `mcp_search` and `mcp_select_tool` discover and enable external tools. Decisions tools are offered only with that role configured. |
| Compose tools | `codemode` runs a bounded expression. Each inner call keeps its own permission check. |

Tools use the server account's access in both directory and volume sessions.
The `claude` adapter runs Claude Code's own tool loop rather than ev's.

## Permission checks and approvals

Set the mode when creating the session. `full-access` is the default:
effects run without asking. `ask` records an approval before effects
such as commands, edits, browser actions, and selected MCP calls.
`read-only` rejects effects without asking. Observe the effect shown
for the specific call, not just the model's description of its plan.

In the terminal, `y` approves and an empty answer, `n`, or Esc declines.
An unanswered approval is declined when its turn ends. An unattended
`ev ask` refuses calls requiring approval. Some cross-session reads or
messages follow `approvals.sessions` even in `full-access`; see
[Sessions](sessions.md). A child cannot raise its parent's privileges.

## Read-only sessions

```sh
ev ask --permissions read-only "review the error handling in src/"
```

This mode stops new commands, file writes, all calls to selected MCP tools, desktop
actions, outbound session mail, and new bug reports.
Reading files, polling a shell already started, observing a desktop, and
recording a question or plan in the journal can still work. Saving a plan
as a file cannot. The Claude adapter offers only Read, Glob, and Grep.

Read-only is not an OS sandbox or a networking prohibition. Configured
Decisions calls can send evidence to their provider. MCP discovery can
start or contact trusted servers, but invoking a selected MCP tool
requires approval in `ask` mode and is blocked in `read-only`. A delegated
child remains read-only.
Don't run an older server on a state directory containing read-only
sessions: a build predating that mode may not enforce it during replay.

## File and shell work

The working directory resolves relative paths. It does not confine the
server account. `edit_file` requires one exact match per edit and applies
the ordered edits together. Shell commands can outlive the call. When a
reply says a command is still running, use that process ID to poll or stop
it rather than start it again. Stopping a turn and knowing which external
effects happened are separate questions.

When an assistant moves to a new chapter, a running local shell stays
with the chapter that started it. Use `shell` with `action: "list"` to find
the handles available in the new chapter. For example, `1:sh2` identifies
chapter 1's `sh2`. Use that full handle to poll or stop it. These processes
count toward the same eight running shells. Archiving the original chapter
or shutting down the server stops them.

If the initial shell call finishes without truncating the output, EV can
show test counts and named failures for Cargo, Go, pytest, Jest, and Vitest.
Use `go test -v` or `go test -json` for Go and `jest --verbose` for Jest to
include individual results. If you collect the result by polling or no test
summary appears, check the shell output and exit status instead.

To use an uploaded image in a workspace, find its attachment ref in
`session_context` with `section: "messages"` and ask the model to save
it with `save_attachment`. A pasted image alone creates no file. Pick a
new relative path with an existing parent and link to the actual path
returned; the stored MIME type can determine the extension. The tool
refuses existing files and unsupported filesystems rather than replacing
them. `view_artifact` stays within the workspace or reads attachment refs
from the current session; it returns a still image, not raw file bytes.

## Skills

Put a UTF-8 `SKILL.md` in a skill directory. Its YAML header can name the
skill and describe when to use it. Start the file with a line containing
only `---`, and end the header with another `---` line. EV accepts LF and
CRLF line endings and an optional UTF-8 byte order mark.

EV discovers skills when it creates a session: from `$EV_HOME/skills`
and supported skill directories in the workspace and its ancestors,
stopping before the server home. A session volume searches only its own
tree and rejects paths that escape it. A new skill or changed catalog does
not retroactively alter a session.

Write `$skill-name` in a message to include it on the next turn. If names
collide, use `skill` with the exact installation path. Skill resources
stay within the skill directory. A skill cannot grant tool permissions.
See the [discovery code](../crates/ev-tools/src/skills.rs) for supported
directories and bounds.

### Default skills

The server installs these in `$EV_HOME/skills` when it starts:

- `ev-git-commit` turns working-tree changes into logical local commits.
- `ev-gh-submit-pr` opens or updates the branch's pull request.
- `ev-gh-review-pr` reviews a pull request, and posts the review if asked.
- `ev-gh-fix-pr` does one round of fixes for findings, comments, failed checks,
  or conflicts.
- `ev-gh-babysit-pr` repeats review and fixes until the pull request is ready.
  A new subagent reviews each round, and it stops after three rounds of fixes.

The pull request skills need the [GitHub tools](#built-in-github-mcp),
which Claude Code sessions do not have.
A new server version updates a skill you have not changed. A skill you edit,
replace, or delete stays as you left it. To get ev's version back, delete the
skill's directory and its entry in `$EV_HOME/skills/.ev-defaults.json`, then
restart the server.

## Code mode

`codemode` evaluates a bounded Lisp-like expression and returns its
final value. Use it to filter a large result before sending it back to
the model, not to bypass approval.

```text
(let reply (call "read_file" {"path":"rows.json"})
     rows (json (get reply "data" "content"))
     {"count":(len rows)})
```

For a small UTF-8 CSV file with a header, set `format` to `csv_header`
when you want to select columns by name. For example, given `ledger.csv`
with an `amount` column containing numeric strings:

```text
(let reply (call "read_file" {"path":"ledger.csv","format":"csv_header"})
     rows (get reply "data" "rows")
     {"total":(sum row rows (num (get row "value" "amount")))})
```

Each row has `start_line` and `end_line` (inclusive physical line numbers)
plus a `value` object keyed by the exact header names. A single UTF-8 BOM
at the start of the file is skipped before parsing the header. Cells remain strings,
including empty cells and numbers with leading zeroes. This format reads the
whole file: omit `line_count` and leave `start_line` unset or set to `1`.
The input and encoded result are each capped at 2 MiB inside code mode,
or 64 KiB for a direct `read_file` call. Malformed or oversized CSV fails
without returning partial rows. Omit `format` to read the raw text instead.

A failed call stops the program; earlier effects are not rolled back.
A timed-out shell can still be running. Programs cannot recurse into
code mode or call session, question, or subagent tools. The
[code-mode tool description](../crates/ev-tools/src/codemode/mod.rs)
lists the language and limits.

## Browser and desktop

Use browser snapshots or reads to understand a page before acting.
Browser sessions use private headless Chrome on the server; the tool does
not operate the user's ordinary browser window. Close tabs and backing
resources when they are no longer needed.

For browser `press`, put the key or chord in `text`. Symbol keys use a
US keyboard layout. `?` sends the symbol without Shift held; `Shift+/`
sends the same symbol with Shift held. Use `Control++` for Control and
the `+` key.

`computer` operates native windows on the executing machine, not on the
machine displaying the client. Its native desktop is shared by all host
sessions there. On macOS, grant that runtime Accessibility
and Screen Recording only if needed. Linux desktop control is for an
attached X11 display with an accessibility bus. Run `diagnostics` before
requesting actions; lack of the relevant capability is not a reason to
fall back silently to unverified input.

Observe, choose a window/control from the result, act, then observe
again to verify the outcome. Refs are opaque and can go stale; get a
fresh observation, never guess a replacement. Use semantic actions when
offered. When an action sends physical input, pin the expected window
and focus. A failed delivery can have an uncertain outcome: inspect
before retrying, especially for text entry and clicks. The
[request schema](../crates/ev-computer/src/desktop/request.rs) owns exact
fields, enumerations, bounds, and action availability.

## Operations

`timeout_ms` is optional on every action (default 10000, maximum 30000).

| Purpose | Action | Required fields | Optional fields |
| --- | --- | --- | --- |
| Check setup | `diagnostics` | | |
| List windows | `windows` | | |
| Wait for a window | `wait_window` | `app`, `title`, `pid`, `app_path`, or `newer_than` | `match` |
| Read a control tree | `snapshot` | `window` | `root`, `mode`, `depth`, `child_offset`, `max_nodes`, `projection` |
| Search controls | `find` | `window`; `role` or `name` | `root`, `match`, `state`, `depth`, `max_nodes`, `projection` |
| Wait for a control | `wait` | `window`; `role` or `name` | same as `find` |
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

Native support depends on the control and the platform. A control's
`actions` list is the authority for semantic actions, and an action the
platform cannot perform fails with `UNSUPPORTED` and a message that names
the alternative.

For pixel input, window space starts at that window's top-left corner;
screen space omits `window`. Drag uses window space. The screenshot
result describes the image-to-point scale. `close_app` quits the
application on macOS but requests closure of one window on Linux.
On macOS, `unverified_drop: true` skips the same-window release check;
Linux refuses that option. Use `release_input` only after a failed
physical action leaves held input uncertain: it can release input a
person is holding on the shared desktop.

On macOS, `record` writes a 1–24-second region of the main display into
`.agi.local/computer-recordings/` under the working directory. In
`ask` mode it requires approval. The video is not attached to the
conversation and is not automatically deleted or ignored by Git.
`nominal_fps` is container metadata, not presented frame pacing;
missing metadata is null with a `metadata_note`. Linux cannot record
and does not ask for a recording it cannot perform.

## MCP servers

Configure [Model Context Protocol](https://modelcontextprotocol.io/)
servers on the machine running EV. The profile file is
`$EV_HOME/mcp.json` and must be private; the project file is
`.mcp.json` in the session's working directory. Both wrap definitions
in a `servers` object; when names clash, the profile wins.

```json
{
  "servers": {
    "example": {"transport":"stdio","command":"/absolute/path/to/mcp-server","args":[]}
  }
}
```

A cloned project cannot start a server until you approve the exact
definition. Run `ev mcp list`, inspect it with `ev mcp show NAME`, and
then use `ev mcp trust approve NAME FINGERPRINT`. An edit changes its
fingerprint and requires approval again. Manage a profile definition with
`ev mcp add NAME FILE`; supply a file containing just that definition.
Use `ev mcp auth NAME` or `ev mcp logout NAME` for OAuth. Most management
operations, including trust changes, must run on the executing machine.

The model finds tools with `mcp_search` and uses `mcp_select_tool` to
enable tools for the next model request. Pass `server` and either one `tool`
name or `tools` (1–32 names). A batch reports selections and per-name errors;
it fails if none was selected. Remote transport is not extra permission to call a
tool. EV listens for tool-list changes over stdio and relists HTTP tools
rather than subscribing to HTTP change notifications.

## GitHub

Run `gh auth login` on the server's machine. There is nothing else to set
up: EV uses the active account and can do what that login permits. Any
client admitted by EV acts through it.

An optional private `$EV_HOME/github.json` changes that. `repositories`
limits EV to the ones it lists, which are also those the iOS library and
the warmed pull request list show. `token` replaces the CLI's login, and a
GitHub Enterprise server needs one with its `web_url` and `api_url`. Use
HTTPS except for a local fixture.

```json
{"repositories":["owner/repository"]}
```

Read and comment from the native clients, or put a repository, issue,
or pull request into a [session workspace](sessions.md). A pull request
input captures a pinned head plus its discussion. The API uses the
configured GitHub credential; Git fetch uses the server account's own
Git credentials. Inspecting a pull request does not prepare a checkout.
For a failed check, select its job and attempt before reading the log.
Use **Earlier lines** and **Later lines** to page without skipping the
context between segments. Reversing direction reopens the exact windows
remembered for the selected attempt. The client keeps up to 1,024 adjacent
windows; beyond that history, it requests the next adjacent page. **Try Again**
retries the same request.
A retryable download failure is not an oversized or missing log.

A write can have taken effect even if the reply was lost. Reuse the
existing draft/request identity and reconcile it rather than posting the
same comment again. The [wire reference](http-api-routes.md) owns request
fields, markers, updates, log windows, and warming.

### Built-in GitHub MCP

Native ev sessions can find `ev_github` with `mcp_search` (set `server`
to `ev_github` to search it without waiting on other servers), then enable
individual tools with `mcp_select_tool` (for example,
`{"server":"ev_github","tool":"get_issue"}`). There is no MCP process,
external endpoint, or separate login. Calls use the same server GitHub
service as the native clients.

Use `search_issues` with `repository` (`owner/name`) and `query` to find
issues and pull requests without paging through `list_issues` or
`list_pull_requests`. For example, use `"job log" is:open author:@me
 in:title sort:updated-desc` as the query. GitHub interprets the query;
`repository` fixes the scope. A matching `repo:` is accepted, but another
`repo:`, `org:`, or `user:` is rejected. Use `author:` to filter by author.

Omit `kind` for both types, or set it to `issue` or `pull`. GitHub App user
access tokens require a type, so search each kind separately with those
credentials. Follow `next` as `page`. The response includes GitHub's
`total_count`, short body excerpts when available, and a note when GitHub
reports incomplete results. GitHub's [search API](https://docs.github.com/en/rest/search/search#search-issues-and-pull-requests)
limits authenticated search to 30 requests per minute and exposes only
the first 1,000 results. Narrow the query to reach matches beyond that.

For issue-to-PR work:

1. Call `get_issue` with `repository` and `number` to get the report and
   its comments. Use `search_issues` for related work or to check for a
   duplicate. Follow the returned `next` page and check `complete` on
   detail reads.
2. Patch and test in the workspace. Push the branch separately with
   authorization. Call `create_pull_request` with the pushed `head`,
   `base`, `title`, `body`, and `draft` as appropriate. The tool does not
   push, merge, or request reviewers.
3. Use `watch_pull_request` to observe the pull request. To wait for news,
   pass the `version` it gave as `seen`, with `wait_seconds` (up to 3600). The
   call returns when there is a push, comment, review, conflict, failed check, or
   when all checks pass; `changed: false` means time ran out. A message that
   steers the session ends the wait at once, with `interrupted: true` and no fresh read. A full read returns conversation
   comments, reviews, inline activity and check coverage for the observed
   head, with head/base pins. It reads the first and, when GitHub supplies
   a last-page link, the last upstream page of each discussion source.
   Check coverage. The
   watch does not fetch live thread resolution; use `get_pull_request`
   for that. The watch is not an atomic GitHub feed, nor does it establish
   which checks branch protection requires. Discussion `complete` describes REST
   page coverage; thread resolution can still be unknown. Check for omitted
   entries, unresolved threads, and pagination before calling it clear.
   `get_discussion_page` can follow GitHub's upstream pages when the
   snapshot is incomplete, and `get_body` returns longer text by byte
   window; a next window needs the `body_version` of the one before, and
   is refused if the body was edited. Use `get_checks` to identify Actions jobs
   and `list_pull_files` to inspect changed files. Use `patches: true` to
   include patches that fit the reply. For one file, use its exact `path` with
   `patches: true`; the lookup scans pages for you. `get_pull_request` returns
   `merge_base_sha` separately from GitHub's recorded `base_sha`. If the
   compare fails, `merge_base_sha` is null and `merge_base_note` says why.
   `get_job_log` reads a window of at most 8 KiB in the original log. Only
   `state: readable` includes a `segment`. For later text, pass `segment.end` as `offset` until it
   reaches `segment.total`. For earlier text, pass `segment.offset` as `before`
   until it reaches zero. `not_yet` means the job has not finished; `error`
   is worth retrying. See the [log-window reference](http-api-routes.md#github).
4. When a fix is needed, patch, test, and push as a separate action. Verify
   the new head before posting a `reply_to_review_thread`. A reply does not
   resolve a thread; `set_thread_resolution` is a separate write. Watch again
   until the requested deadline, handoff, or a
   blocker. To resume in the same session, use the last observed head and
   comment/review IDs from its history. Nothing polls after the turn ends.

`submit_review` takes inline `comments` and posts them with the
summary as one review. They need `base_sha`, from the `list_pull_files` reply
they were written against. Before sending or asking, ev refuses a review whose
pull request closed, whose head moved, or whose inline comments were written
against another base. It also refuses more than 3200 KiB of arguments, an
approval or change request on the account's own pull request, and any comment
outside the diff. It names every misplaced comment and the lines that can take
one, and checks again before sending.

Use `merge_pull_request` only when the user asks to merge. Read
`get_pull_request` for `head_sha`, `item.base.ref`, `merge_methods`, and
mergeability. Pass the head SHA as `commit_id`, the target branch as `base`,
and the requested `merge_method`, or an allowed method if none was requested.
Omit `checks` or pass `checks: "any"` to merge without reading checks. If the
user made the merge depend on checks, wait for passing checks on that head
with `watch_pull_request` and pass `checks: "passed"` to require them at
dispatch. GitHub still enforces its branch rules and allowed merge methods.
GitHub guarantees the named head SHA, but does not pin the base branch. ev
checks the base just before sending
and reads it again after a successful merge. The receipt reports the
branch and warns if it differs from the requested branch, or if it could
not be verified.

Writes (including merges) follow the session's permissions: full-access sessions send them
without asking, `ask` sessions ask first, and read-only sessions refuse them.
The approval shows the effective GitHub account and destination; if either
changes before dispatch, ev refuses the write. `get_job_log` follows the same
rule because it puts an excerpt in model context and the session journal.
Supply a unique 32-character lowercase hex `operation_id` for each intended write.
If delivery is uncertain, use `get_operation` with the same repository and
ID. This is an observation, not a dispatcher. An unknown result or a
missing receipt does not prove the write failed. Never switch IDs to retry
an uncertain write.

## Jira

Save a private `$EV_HOME/jira.json` with the tenant HTTPS `site` origin,
account `email`, and unscoped Jira Cloud API `token`. A scoped token
that requires the Atlassian gateway is not supported. Any admitted
client reads as that account. The Mine view only filters a listing;
underlying issue permissions still come from Jira.

Use a ticket's browse URL from that site's origin as a workspace
source. EV writes an issue capture into the workspace; it does not edit
Jira. The capture can persist after upstream permissions change, so
choose sources appropriate for the session's readers.

## Decisions

The optional Decisions role provides a typed second opinion, not a
replacement for the working model or Goals. To enable it, save a Typesafe
provider key and enable **Decisions** under **Settings > Defaults**.
Credentials are local-only; review [server access](remote.md) before
enabling a role that sends session evidence to a provider.

In CI, distinguish No from no answer even under `set -e`:

```sh
status=0
ev decide "Does the change include a regression test?" > verdict.json || status=$?
case "$status" in
  0) printf '%s\n' yes ;;
  1) printf '%s\n' 'no or uncertain'; jq -r .reason verdict.json; exit 1 ;;
  *) printf '%s\n' 'No decision was returned' >&2; exit 2 ;;
esac
```

The role shares an hourly budget. An unavailable role, exhausted budget,
or provider failure does not return a substantive No.

## Bug reports

`report_bug` queues an investigation and may publish to `cirocosta/ev`
using the server's `gh` credential. Repository readers can see the issue.
In `ask` mode approve a new report first; read-only sessions can only
check status. Keep the original report ID and use `action: "status"`
rather than make another report. `publication_unknown` means the
server could not confirm the outcome, not that nothing was published.
