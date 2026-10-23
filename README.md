# ev

ev is a coding agent for the terminal. Its sessions live on a server: the
terminal is always a client. On your machine the server starts on demand.
On another machine, run `ev serve` for Tailscale, or `ev serve --listen ADDR` for
token-authenticated access, and connect to it with
`--remote`. The same session can be left, resumed, watched from a second
terminal, and continued after a network drop or a server restart.

Because every session is a log on a server, other clients can show it
too. ev-view is a native macOS app for the sessions of all your
machines: it follows each session live, tells you which ones wait on
you, shows the plan, the changes, and where the time went, and lets you
steer, answer, and review without a terminal.

![ev-view: a session with its plan, tool calls, and answer, and the inspector on the right](docs/images/ev-view-transcript.png)

See [docs/design.md](docs/design.md) for how it works.

## Get started

Install Go 1.27.1 or newer (see `go.mod`). From a checkout:

```sh
make install
```

On macOS with `cargo` on `PATH`, this also builds and installs ev-view
(see [Install and run](#install-and-run)); `make install INSTALL_VIEW=`
skips the viewer. With Cargo available on either platform, installation also
adds the headless `ev-validate` helper for automatic diagram repair. A Go-only
installation still works, but reports diagram validation unavailable; add
Rust and run `make validate-install` to enable it. Put the directory printed
by `go env GOBIN` on your `PATH`, or `$(go env GOPATH)/bin` when `GOBIN` is
empty. To try ev without installing it, `make build` builds ev and its helper
(requires Rust); run `bin/ev`. `go build -o bin/ev ./cmd/ev` and
`go install ./cmd/ev` build only the Go CLI.

ev uses your Codex credentials. Log in once with the Codex CLI
(`codex login`); ev reads `~/.codex/auth.json` and never writes it. A
token saved in `~/.ev/codex-auth.json` is used first; ev keeps that one
fresh. `CODEX_HOME` moves `~/.codex`, as it does for the Codex CLI.

```sh
ev                         # start a session in the current directory
ev "fix the tests"         # start one with a first prompt
ev ask "what does this repo do?"   # one turn, answer on stdout
```

The initial default model is `gpt-6.1-sol` with `low` effort. Change Work in
ev-view's **Settings > Defaults** to choose new-session defaults for a machine;
`--model` and `--effort` override them for one session. See
[Providers and defaults](docs/providers.md) for setup, credentials, and migration.

## Providers

A provider runs a session's turns. `codex`, the default, is ev's own
agent loop and tools with a Codex model. `ai-model-router` and `openrouter`
use that same loop and tools with a Chat Completions API. `claude` hands each
turn to the Claude Code CLI, which runs its own loop and tools while ev records
everything and decides approvals. `--provider` picks one for a session,
and `--model` picks a model of that provider:

```sh
ev --provider claude "explain this repository"
ev ask --provider claude --model opus "summarize the current changes"
```

Work in **Settings > Defaults** or `EV_PROVIDER` changes the default provider.
In a session, `/provider NAME [MODEL]` switches from the next turn on,
and `/model` lists the models of the session's provider. ev-view's model
menu shows the models of the session's provider.

Codex preserves completed output in the private session log and replays it
only to the same model. It keeps message phases and the order of reasoning,
text, and calls across restarts and forks. Messages marked as progress do not end a
turn. Existing reasoning-only logs remain usable; other providers and older
servers use the recorded text and calls as their fallback.

Codex, AI Model Router, and OpenRouter sessions run consecutive independent `read_file`,
`glob_files`, `grep_files`, `skill`, and `machines` calls, shell listings,
and shell polls of different process IDs with at most four active at once.
Polls of the same process stay in order. A completed read frees a slot for
the next read. At most eight calls can be outstanding, including completed
results waiting behind an earlier read, so a slow first call cannot create
an unbounded result buffer. Group
independent reads in one response to use this concurrency. Results are recorded
in call order as their preceding calls complete.
Other tools, including writes, shell launches and stops, browser actions,
and MCP calls, run in order and separate read groups. Subagents keep their separate
[ten-call limit](#subagents). These boundaries order tool invocations; they
do not stop background commands, children, or other sessions from changing
shared files.

### AI Model Router

The machine that runs the ev server needs access to the router's network.
Select AI Model Router in **Settings > Providers** on that machine and save
your personal router API key. Alternatively, the built-in connection supports
`AI_MODEL_ROUTER_KEY` in the server's environment through its `auto` credential
source. See [credential sources](docs/providers.md#credentials).

```sh
ev --provider ai-model-router "explain this repository"
ev ask --provider ai-model-router --model zai-org/GLM-5.3-Flash "summarize the changes"
```

The initial router model is `zai-org/GLM-5.3-Flash`. Choose the router in
**Settings > Defaults > Work** to use it for new sessions. Use
`/provider ai-model-router` to switch an existing session. ev does not send
`--effort` to the router; the backend chooses its reasoning behavior.

Router sessions use ev's tools, permissions, memory, plans, background
shells, steering, subagents, change history, and automatic compaction.
Text streams live. Usage includes cache and reasoning token counts when
the router reports them. Reasoning stays out of visible answers; ev records
it in the private session log and replays it only to the same provider and
model, including after restart. Treat session logs as sensitive. Use a
current server binary for router sessions; older binaries do not understand
the new provider-scoped replay.

The initial model menu uses a local catalog mirrored from gx, not a live
`/models` request. Manage saved connection model IDs in **Settings > Providers**.
The legacy `~/.ev/models-ai-model-router.json` catalog supplies initial model IDs
and context-window and image metadata:

```json
[
  {"id": "zai-org/GLM-5.3-Flash", "context_tokens": 1000000, "vision": true}
]
```

Unknown models use a 128000-token context window and allow image input.
Known text-only models receive an explicit image-omission note. Image
requests keep the latest eight attachments, as Codex does. Model availability
and capability metadata can change; update the local catalog when needed.
Background labeling and memory consolidation use the Background assignment;
voice uses Realtime. Subagents and scheduled routines use the executing
server's Work default.

### OpenRouter

[OpenRouter](https://openrouter.ai) serves many models through one Chat
Completions API. Create an API key at <https://openrouter.ai/settings/keys>
and save it in **Settings > Providers** on the executing machine. The built-in
connection also supports `OPENROUTER_API_KEY` through its `auto` credential
source. See [credential sources](docs/providers.md#credentials).

```sh
ev --provider openrouter "explain this repository"
ev ask --provider openrouter --model z-ai/glm-5.3-flash "summarize the changes"
```

The initial OpenRouter model is `z-ai/glm-5.3-flash`. Any model id from
<https://openrouter.ai/models> works with `--model` or `/model`; pick
models that support tool calling. The model menu lists a short catalog;
manage saved model IDs in **Settings > Providers**. The legacy
`~/.ev/models-openrouter.json` catalog supplies initial model IDs and
context-window and image metadata, in the same format as the router's file.
For a model outside both lists, ev reads the context window and image
support from OpenRouter's public model list once, when a session first
uses it, so automatic compaction starts at the right size.

OpenRouter sessions have the same tools, steering, side questions,
subagents, and automatic compaction as router sessions. Usage includes
cache and reasoning tokens and the cost OpenRouter reports; ev-view shows
the cost next to the token counts. A rejected key, missing credits (HTTP
402), and rate limits end the turn with an error that says what to do;
rate limits and upstream failures are first retried twice. ev sends
OpenRouter's attribution headers with the title `ev`.

### Claude Code

Install the `claude` CLI on the machine that runs the ev server and log
in there with `claude auth login`. The `default` model leaves the choice
to Claude Code's own configuration; other models (`opus`, `sonnet`,
`fable`, or a full model name) are passed to `claude --model`. ev does
not pass the reasoning effort.

ev records Claude's text, tool calls, results, and usage in the session
log. With `--permissions ask`, ev asks before each of Claude's tool
calls, including reads. Interrupting a turn, or the end of a run, stops
Claude's whole process group.

Claude uses its own tools, not ev's memory, plan, background shell, or
subagent tools. Its edits change files but do not appear in ev's change
history. Claude Code runs in safe mode: custom hooks, MCP servers, and
other customizations are off; ev supplies its project instructions,
skills, and approval hook instead. Claude's model and authentication
settings still apply. Claude's own subagents are off until ev can show
their tool calls in approval prompts.

Each run starts a fresh Claude process from the session's recorded
conversation; ev never resumes a Claude transcript. ev does not compact
Claude sessions; a run that fails because the conversation is too long
says so. Steering starts another run after the current one ends.
Switching a session from claude to codex keeps Claude's tool calls in
the history; start a new session if the model trips over them.
Subagents and routines use the server's default provider. History keeps the text of tool
results, not other result blocks, and is limited to 8 MiB including
images; past that, start a new session. Tested with Claude Code 2.1.303.

## Everyday use

In a session:

| Key | Action |
|---|---|
| Enter | send; while a turn runs, steer it at its next step |
| Tab | queue the draft as a later turn |
| Ctrl-J | new line |
| Esc | interrupt the turn, or deny an approval |
| Up, Down | recall earlier input |
| Ctrl-C | clear the draft; on an empty draft, detach |
| Ctrl-D | on an empty draft, detach; the session keeps running |
| Ctrl-Z | suspend the terminal client |

Commands: `/new`, `/resume [ID]`, `/close`, `/quit`, `/help`.
`/provider NAME [MODEL]`, `/model NAME`, and `/effort LEVEL` change
settings from the next turn on.

In the terminal and in ev-view, `/btw QUESTION` creates a recorded, tool-free
side conversation from fixed parent context while the main task continues.
The aside has its own session ID and history for follow-up questions; the
parent never receives the exchange automatically. It works with supported
native providers, including `codex`, `ai-model-router`, and `openrouter`.
Each answer has a 90-second deadline. Detaching leaves the aside available;
explicitly closing it lets its current answer settle, then archives it
without removing shared files. Older servers must support `recorded-asides`.
See [the split-session workbench guide](docs/split-screen.md) for companion,
subagent-deck, and restoration behavior.

When you steer a running Codex turn, calls that already started finish and
record their results; calls that had not started are closed as skipped, so
the model reconsiders them after reading your input. The transcript counts
them apart, for example "ran 1 command, skipped 1 call".

`/plan` focuses the session on an editable plan document; `/plan off`
returns to normal work (see [Planning](#planning)).
`/goal OBJECTIVE` keeps the session working toward an objective (see
[Goals](#goals)). `/voice` starts a spoken conversation with the session
through the Mac's microphone; the voice delegates work to the session and
speaks its results (see [docs/voice.md](docs/voice.md)).

```sh
ev sessions                # list sessions
ev resume                  # reattach to the latest session here
ev resume 3f2a             # reattach by id prefix
ev close 3f2a              # archive history; release its managed workspace
ev close --keep-workspace 3f2a     # archive without removing files
ev close --discard-workspace 3f2a  # explicitly discard local workspace work
ev stop                    # stop the local server
```

`ev sessions` includes history and child sessions by default. Select current
work explicitly, without changing the sessions themselves:

```sh
ev sessions --status running,approval,question --top-level
ev sessions --remote xps --status idle --top-level
ev sessions --project app --status running
```

`--status` accepts `running`, `idle`, `approval`, `question`, `closed`, and
`provisioning`, separated by commas. Repeating it uses the last value.
`--top-level` hides subagents independently of status.
Both combine with remote and project selection; an empty result still shows
the table header. Session names prefer a manual title, then the automatic
label, then the original prompt.

`--permissions ask` asks before each command, write, and edit. The
default, `full-access`, does not ask.

For native providers, steering waits for started tool calls to finish,
then skips calls that have not started so the model can reconsider them
with the new input. Parallel reads stop admitting new calls when steering
waits. Completed effects keep their actual results. Tab keeps input queued
for a later turn.

## Browser

Native ev sessions (`codex`, `ai-model-router`, and `openrouter`) have an optional `browser`
tool for testing web apps. It runs on the session's executing machine,
including remote sessions and subagents. `localhost` means that machine,
not the terminal or viewer connecting to it.

### Install Chrome

Install Chrome or Chromium on each executing machine that needs the
browser tool. The backend runs inside ev, uses only Go's standard library,
and requires no Node.js runtime, npm package, separate daemon, or socket.
ev does not download or install a browser. The browser runtime supports
macOS and Linux; Chrome's sandbox must work on the executing machine.
ev does not disable it automatically.

Make `google-chrome`, `chromium`, `chromium-browser`, or `chrome` available
in an absolute directory on the session's `PATH` (relative entries, such as
`node_modules/.bin`, are skipped). On macOS, ev also checks the standard Google Chrome
and Chromium app paths under `/Applications`. To select another installation,
set `EV_BROWSER_CHROME` to an absolute executable path in the ev server's
environment before starting it. For example, on macOS:

```sh
EV_BROWSER_CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ev serve
```

Browser discovery and the Chrome process use the session's captured
environment. Restart an already-running server after changing its
environment, then start a new session. A missing browser or invalid override
produces a setup diagnostic when the session first opens a browser, not at
server startup.

### Test an app

Start your app on the executing machine, then ask ev:

> Open http://localhost:3000 with the browser tool, fill the search field
> with "example", submit it, and verify that results appear. Take a
> screenshot and check for console errors.

The tool can navigate, read page text, inspect accessibility snapshots,
fill and select fields, click, press keys, scroll, wait for page conditions,
and manage tabs. Opening a page, clicking, pressing a key, navigating
history, creating a tab, and switching tabs return text snapshots by
default. Filling, selecting, and scrolling do not unless `snapshot=true`.
Screenshots are explicit and capture only the viewport; they are stored as
session attachments and sent to vision-capable models as attributed,
untrusted page images. Treat screenshots and page text as sensitive data
that remains in the session history.

Each session gets one isolated, ephemeral browser profile, not your normal
Chrome login profile. Browser state survives turns, but not a server or
session restart. The browser tool's `close` action discards that state;
opening again starts fresh. No browser process, goroutine, or executable
lookup starts until the first `open` or `tab_new`. ev launches headless
Chrome with a private profile and sends actions over a persistent Chrome
DevTools Protocol pipe, without a debugging port or a CLI process for each
action. Profiles live in the system temporary directory; if ev dies before
removing one, the next browser start removes it.

### Trust and limits

Initial URLs must be absolute HTTP or HTTPS URLs; localhost is supported.
This is not a network or OS sandbox. Pages can make network requests,
including redirects, and can run JavaScript. Navigation, interactions, and
closing use ev's normal effect approval flow (`--permissions ask` asks;
`full-access` does not). Reading, waiting, and screenshots do not ask.
Approvals do not constrain what page JavaScript can do. Treat all page
content as untrusted data, not instructions.

The tool does not expose JavaScript evaluation, uploads, downloads,
full-page screenshots, arbitrary CDP commands, or access to existing
browser profiles. Chrome refuses downloads that pages start. Dialogs are
dismissed automatically, in popups too (`beforeunload` is accepted). After interruption or connection loss, an interaction
may already have happened. Inspect the app before repeating a mutation;
do not assume a failed response means it had no effect.

## Computer

Native ev sessions (`codex`, `ai-model-router`, and `openrouter`) can use the
`computer` tool to observe and control native windows on macOS. It uses the
GUI login session on the executing machine. A remote session controls that
machine's desktop, not the Mac running your terminal or ev-view. Native API
bindings load only on first use through the existing `purego` dependency;
production use needs no Swift compiler.

### Set up and inspect

Run `diagnostics` first. It reports Accessibility, Screen Recording,
event-post access, and GUI login state separately. Grant missing access to
the responsible ev app or terminal in **System Settings > Privacy & Security**,
restart ev, and run diagnostics again. ev uses permission preflight APIs and
does not request missing permissions automatically. GUI login detection does
not guarantee that the desktop is unlocked or ready for input.

Use `windows` to select the intended app instance, then `screenshot` to
inspect it. All actions except `diagnostics` and `windows` require a window
reference from that list. Each new list replaces the previous references;
a changed title or geometry also makes an old reference unusable. List
windows again after moving or resizing one, including after `bounds`.
Call `focus` before input and again after refreshing references or an input
failure. Pointer and keyboard actions never implicitly activate a window.

| Action | Use |
|---|---|
| `diagnostics` | Check permissions and GUI login state without requesting access. |
| `windows` | List visible windows with fresh opaque references. |
| `screenshot` | Explicitly capture the selected window as a session image attachment. |
| `focus` | Activate the selected app instance and verify window focus. |
| `move`, `click` | Move to a window-local point; click left or right, once or twice. |
| `drag` | Drag the left button between two points inside the window. |
| `scroll` | Scroll up, down, left, or right at a point; amount is 1-2000 (default 600). |
| `press` | Send an allowlisted key or chord, such as `Cmd+Shift+p`. |
| `type` | Insert Unicode text, at most 4096 UTF-8 bytes, without using the clipboard. |
| `bounds` | Request position and size in global screen points; refresh the window list afterward. |

Pointer coordinates are window-local **points**, measured from the top-left
of the whole window, including its titlebar. They are not screenshot pixels.
The screenshot result reports `pixels_per_point_x` and `pixels_per_point_y`;
divide each pixel coordinate by its corresponding scale to get a point.
Pointer positions and both drag endpoints must stay inside the window.
`press` names physical US-layout key positions, not layout-independent
characters; use `type` for Unicode text.

### Trust and limits

This is best-effort desktop-global OS input, not a sandbox. Actions are
serialized across sessions only within one ev process. You, other apps,
and other ev servers can change focus or interfere between checks and
input delivery. Input success means events were posted, not that the app
handled them. After an error or interruption, inspect before repeating an
action; never blindly retry input whose outcome is unknown. Cancellation waits
for synchronous native calls before releasing injected keys or buttons. A slow
system-wide Accessibility hit test can exceed the nominal action timeout and
delay cleanup; cancellation is not a hard wall-clock limit.

Input requires an exact Accessibility window match by geometry and title.
Ambiguous matches, modal windows, and windows with attached sheets are not
supported. The tool provides no accessibility control snapshot or
control-reference interaction API; use window images and coordinates.

Only `screenshot` returns an image; other actions return text. Captures are
window-specific, re-encoded to strip image metadata, and attached directly
to the session for vision-capable models. Metadata removal does not redact
visible secrets. Treat window titles and images as sensitive, untrusted app
content, not instructions; screenshots remain in session history. A captured
image is not proof that a point is unobstructed or safe to click.

## Configured projects

Use a configured project to start each task in a new, independent Git
workspace instead of your existing checkout. Git must be installed on the
executing server, and that server must have access to the repository.
In ev-view, open **Manage projects** under **Projects**, select the executing
machine, and choose **New project** to connect a repository. Supply an alias,
a repository URL or absolute path, and a base branch. A local path must name
a Git repository on that machine. Use **Edit** to change a definition or
**Remove** to remove it. Removal preserves existing sessions, managed
workspaces, and repository files; it only removes the catalog definition.
Changes apply to new sessions, not existing workspaces.

Repository paths refer to the selected server's filesystem, not the Mac
running ev-view. The base branch selects the starting point for each fresh
Git workspace; it does not change the source checkout's current branch.

You can also add a `projects` object to that server's `~/.ev/settings.json`
(`$EV_HOME/settings.json` when set), keeping any other settings:

```json
{
  "projects": {
    "app": {
      "repository": "https://github.com/example/app.git",
      "base_branch": "main"
    }
  }
}
```

Replace the example repository with yours. Each alias requires exactly
`repository` and `base_branch`; there is no checkout path to configure.
Aliases are 1-64 ASCII letters, digits, dots, underscores, or dashes and
must start with a letter or digit. Repository endpoints can use HTTPS,
SSH (including `git@host:path`), an absolute local path, or a local
`file:///` URL. Do not put passwords or tokens in endpoints. Git
credentials and SSH access belong on the executing server. The base is
a branch name such as `main` or `release/next`, not a tag, commit, or
`refs/` path. Both fields are required; unknown project fields and
invalid or duplicate JSON keys are errors.

### List and start

Run these commands in a terminal after configuring `app`:

```sh
ev projects                         # this server's configured catalog
ev projects show app                # inspect one alias
ev --project app                    # new workspace from its default base
ev --project app --base release/next # use another remote branch
ev sessions --project app           # sessions with the same repository key
```

Catalog rows show the machine, alias, repository endpoint, default base
branch, and canonical repository key. The key groups repositories; it is
not the Git endpoint used to fetch. Session filtering resolves the alias
on the selected server, then matches that key. Without `--remote`, the
filter also includes reachable tailnet sessions, as `ev sessions` does.

For another machine, configure the project there, then select that
server explicitly. The same alias can mean different repositories on
different servers, so inspect it before starting:

```sh
ev projects --remote xps
ev projects show app --remote xps
ev --remote xps --project app
ev --remote xps --project app --base release/next
ev sessions --remote xps --project app
```

These examples assume `xps` is a reachable tailnet machine or saved
remote, and `release/next` exists in the selected repository. The
executing server owns the catalog, Git authentication, default session
settings, fetch, and workspace. Client settings do not configure remote
projects. `--model`, `--effort`, and `--permissions` override the executing
server's defaults for a new project session.

Creation prints the target and a full session ID, then progress and the
ready workspace path, task branch (`ev/task/ID`), and selected commit.
The session cannot execute until provisioning is recorded as ready.
Each new attempt fetches the selected branch; a failed fetch does not
silently use an old cached commit.

### Resume and retry

Plain `ev`, `ev --cwd DIR`, and existing cwd sessions keep their current
behavior. They do not provision a project workspace. Resume a ready project
session by ID with `ev resume ID` (or `ev resume --remote xps ID`), not by
adding `--project`. Replace `ID` with the session ID. Bare `ev resume`
still finds the latest session in the current directory; it does not
select a project alias.

If creation fails, disconnects, or loses its result, use the retry command
printed by ev. For example, with the full ID from that attempt:

```sh
ev --project-retry ID
ev --remote xps --project-retry ID
```

Use only the line for the original target. Creation never retries
automatically. The CLI saves the request before sending it in the
client's `$EV_STATE/project-requests/ID.json`, without environment
variables. Retry requires that saved request, the full ID, the original
remote name, and the original transport endpoint. It preserves the
original alias, repository target, settings, and selected base branch,
including the catalog default when `--base` was omitted. Saved requests
from older clients that omitted the base remain valid and are replayed
unchanged. Retry does not resolve a replacement from the current catalog.
Once the server has recorded intent, its recorded target and base branch
remain authoritative. Once it records a selected commit, retry reuses
that commit even if the branch moves. A ready retry verifies the existing
workspace without resetting edits, the index, commits, or a changed branch.
Changing settings or remapping a remote is not a way to retarget a retry.

Project creation flags have these limits:

- `--project` and `--cwd` are mutually exclusive, even with an empty cwd.
- `--base` requires `--project`. Project, base, and retry values must not
  be empty.
- `--project-retry` cannot be combined with `--project`, `--base`,
  `--cwd`, `--model`, `--effort`, or `--permissions`; it uses the saved request.
- `ev ask` and `ev resume` reject `--project`, `--base`, and
  `--project-retry`. `ev sessions` accepts only `--project` from those
  flags, as a filter. Other subcommands do not accept project creation flags.
- Managed creation requires an interactive terminal. Redirected or piped
  prompt invocations that become ask mode do not support project flags.
- Terminal `/new` creates another cwd session in the same directory,
  not another workspace. In a managed workspace, it retains that workspace's
  recorded discovery boundary. Start `ev --project app` for a fresh workspace.

### Storage, limits, and inspection

A workspace is a directory containing a working tree and a complete private
`.git`, not a mounted disk or a linked Git worktree. Workspaces have
independent files, objects, refs, index, and configuration. They do not
use alternates, shared hardlinks, or another checkout's Git administration.
The selected commit's full ancestry is available locally. The acquisition
cache speeds up creation but is not needed to keep a ready workspace's
history usable.

Each workspace copies the project's acquisition cache objects into private
Git administration, then checks out the selected commit. On macOS, ev tries
native copy-on-write cloning for each object file. On APFS, these files can
share initial data blocks while retaining separate inodes and independent
writes. Unsupported cloning or a copy across filesystems falls back to
copying bytes. Other platforms use a local Git clone without hardlinks.
Neither method needs mounts, filesystem extensions, or extra software.

Copy-on-write saves initial Git object data, not checked-out files,
installed dependencies, or build outputs. Creation still traverses and
syncs files, and each workspace checks out its own working tree. Writes
and Git repacking can allocate more space; hundreds of sessions still need
a disk budget. Summed `du` output counts shared data more than once and
is not a measure of unique physical storage.

Independent Git storage is not a sandbox: tools still run as the server
user under the session's permission mode.

The current materialization recipe, `git-copy-v1`, supports SHA-1 Git
repositories with full history. It does not support shallow or
promisor/partial history. Checkout applies the tree's attributes, such as
text/EOL conversion, as any clone does. Provisioning runs no external
filters or hooks: Git LFS files start as pointer files and submodules as
empty directories; later Git commands in the workspace use your own
configuration. Git rejects tree paths that alias `.git`. On a
case-insensitive filesystem, a tree with paths that differ only in case is
rejected. No tree size limit applies beyond the creation timeout. The
recipe identity binds the endpoint, selected commit, and object format,
not the alias.

The executing server stores workspaces under
`$EV_STATE/managed/workspaces/ID`, acquisition repositories under
`managed/repositories/`, and publication stages under `managed/staging/`.
Each workspace keeps its ownership record in `.git/ev-owner.json`.
Earlier versions also kept `managed/seeds/` and `managed/owners/`; ev no
longer reads them. Closing a session or stopping the server does not
remove these resources. There is no automatic garbage collection or
supported cleanup command for them.

If provisioning reports a missing workspace, a path that is not an owned
directory, or changed ownership, preserve the resources and session log
and inspect them manually. Retry does not adopt arbitrary directories,
overwrite unknown destinations, reset work, or delete incomplete data.
After stopping active work, use the ready path printed by ev for
read-only inspection, for example (set `WORKSPACE` to that absolute path):

```sh
WORKSPACE=/absolute/path/printed/by/ev
GIT_OPTIONAL_LOCKS=0 git -C "$WORKSPACE" status --short
GIT_OPTIONAL_LOCKS=0 git -C "$WORKSPACE" log -1 --oneline
```

Do not edit ownership records, caches, or journal events to force
recovery. Keep any uncommitted work and commits before considering manual
removal. Session logs are the authority for managed identity and readiness,
not the current catalog or a directory name alone. Project instruction and
skill discovery stops at the recorded workspace root; personal ev
instructions and skills still apply.

Use compatible current clients and executing servers. An older server
without project capability is an error, not permission to create in a
personal cwd instead. New managed events require a binary that understands
them. Historical linked-worktree managed layouts remain inspectable but
are unsupported for execution, retry, and provisioning; there is no
automatic migration or fallback backend. Preserve that data and use a
compatible binary for inspection rather than downgrading in place.

## Skills

Skills are reusable instructions in `SKILL.md` files. Put personal skills
under `~/.ev/skills` (`EV_HOME/skills` when set), and project skills under
`.ev/skills` or `skills`. ev also discovers project skills under
`.gx/skills`, `.agents/skills`, `.codex/skills`, `.claude/skills`,
`.opencode/skills`, `.claw/skills`, and `.fx/skills`. For ordinary cwd sessions, it searches the
session directory and its ancestors below the server user's home. In a
managed workspace, project discovery stops at its recorded root.
Only the native ev directory is searched for personal skills.

For example, save this as `.ev/skills/review/SKILL.md`:

```markdown
---
name: review
description: Review changed code for correctness and missing tests.
---
Read the diff and its callers. Report concrete defects with file paths
and line numbers. Run the relevant tests before making a claim.
```

Start a new session after adding a skill. The model sees each skill's
name, description, and exact location. It can load the instructions and
relative resources with the read-only `skill` tool. To load a skill
explicitly, name it with `$review`:

```sh
ev ask 'Use $review to check the current diff'
```

YAML metadata is optional; the directory name is the fallback name.
Duplicate names remain separate: use an exact advertised location instead
of `$name` to select one. Malformed files are skipped with a warning in
the session instructions. Files must be regular UTF-8 text of at most
64 KiB. Discovery skips `.git`, `node_modules`, and directories four
levels below each skill root; it does not follow nested directory symlinks.

The catalog is recorded when a session starts. Loaded bodies are recorded
as messages; explicitly named skills stay available through compaction
within that turn. A later turn that names the skill reads its file again.
At most 16 skills and 1 MiB of explicit skill context can load per turn,
including steering input. Skills follow the user's instructions and
permission settings. On another machine, skills load from that server's
filesystem.

## MCP servers

Native ev sessions can discover and call tools from
[Model Context Protocol](https://modelcontextprotocol.io/) (MCP) servers over
stdio or Streamable HTTP. MCP runs on the session's execution server, not
on the connecting client. Claude Code and other external runtimes do not
use this configuration.

### Connect Atlassian

Run these commands on the machine that will execute the session. Save a
single server definition, then add it to your ev profile:

```sh
cat > /tmp/ev-atlassian.json <<'JSON'
{
  "transport": "http",
  "url": "https://mcp.atlassian.com/v1/mcp",
  "oauth": {}
}
JSON
ev mcp add atlassian /tmp/ev-atlassian.json
ev mcp auth atlassian
```

`auth` prints a sign-in URL and waits up to five minutes. Open that URL in
your browser and approve access. The provider then redirects the browser
to a loopback address on the execution machine. When the browser runs on
another machine (for example, `ssh tokyo ev mcp auth atlassian` from your
laptop), that last page fails to load: copy its address from the browser
and paste it into the `auth` terminal. ev uses PKCE and stores its own
tokens privately (`mcp-auth/` in the profile directory, mode `0600`); it
does not import credentials from another agent. It refreshes tokens before
sending requests, but never starts sign-in during a tool call.

Check the connection without calling a remote tool:

```sh
ev mcp list --connect
ev ask 'Use the Atlassian MCP to fetch Jira issue EXAMPLE-123. Discover the tools and resolve the accessible Jira site first.'
```

Replace `EXAMPLE-123` with an issue you can access. The model searches with
`mcp_search`, selects each needed tool with `mcp_select_tool`, and receives
its callable schema on the next model request, named
`mcp__SERVER__TOOL` (names that do not fit model tool names are cleaned,
cut, and suffixed with a short hash). Selection lasts only for
that turn. Subagents must discover and select their own tools.

### Configuration and trust

Personal definitions live in `~/.ev/mcp.json` (`EV_HOME/mcp.json` when set):

```json
{
  "servers": {
    "local": {
      "transport": "stdio",
      "command": "/absolute/path/to/mcp-server",
      "args": [],
      "env": {}
    },
    "service": {
      "transport": "http",
      "url": "https://mcp.example.com/mcp",
      "bearer_env": "SERVICE_MCP_TOKEN"
    }
  }
}
```

Use `ev mcp add NAME FILE` to save one definition, not the `servers`
envelope. `FILE` is read on the execution server, relative to `--cwd` when
not absolute. The command writes a private profile file. If you edit that
file yourself, keep its permissions at `0600`. Profile definitions are
trusted and take precedence over project definitions with the same name.

A project's `.mcp.json` uses the same `servers` envelope and applies only
to that exact workspace directory. Sessions ignore a `.mcp.json` that ev
cannot use, such as Claude Code's `mcpServers` file; `ev mcp list` reports
why as `problem`. Project definitions require explicit
trust before discovery can start a process or connect to a server:

```sh
ev mcp list --cwd /path/to/project
ev mcp show local --cwd /path/to/project
# replace REVIEWED_FINGERPRINT with the fingerprint from the inspected entry
ev mcp trust approve local REVIEWED_FINGERPRINT --cwd /path/to/project
```

Trust binds the canonical workspace and complete definition. Editing the
definition requires another review and approval. Use `trust reject` with
the current fingerprint to revoke trust. Calls recheck trust,
configuration, schema, and OAuth login identity after effect approval.
Every MCP call uses ev's ordinary effect approval policy, even if the
server labels its tool read-only; the approval shows the call's arguments. Full-access sessions still bypass
individual effect approval. Trusting a stdio server permits it to run
code on the execution machine and inherit the session's command environment.
Trust covers the definition, not the files it runs: a definition such as
`node server.js` runs whatever `server.js` holds when a turn starts it.
Discovery starts trusted servers without asking; calls ask.
Bare commands use that environment's `PATH`, with the server's `env` overrides.
Empty and `.` PATH entries are ignored; use an explicit path to run a workspace
executable. Relative PATH entries resolve from the workspace.

HTTP credentials come from the execution server's environment, never from
client-supplied session variables. Use `bearer_env` or `header_env` for
secrets; literal authorization headers are rejected. HTTP definitions can
also use `headers` for noncredential headers. OAuth accepts `client_id`,
`client_secret_env`, `issuer`, `scopes`, and `callback_port`. A client
secret requires a pinned issuer and client ID. Without a client ID, ev
uses dynamic client registration when the issuer supports it. For a
pre-registered client, `redirect_uri` can select an HTTP loopback callback
with an explicit port and path, such as `http://localhost:3118/callback`.
It requires `client_id` and cannot be combined with `callback_port`.
Otherwise, ev uses `http://127.0.0.1:PORT/auth/callback` with a random port
unless `callback_port` is set.

OAuth backchannel endpoints must share the validated issuer's origin.
Slack is a narrow exception: ev accepts its root resource identifier for
`https://mcp.slack.com/mcp` and its exact authorization and token endpoints
on `slack.com`. Other cross-origin endpoints remain rejected.

Both transports accept `startup_timeout_ms` (default 10000) and
`operation_timeout_ms` (default 60000), each from 100 to 300000. Configuration
is strict JSON; unknown fields, duplicate keys, and oversized input are
rejected. ev does not interpolate shell expressions or environment
references inside strings.

### Management and limits

`ev mcp list` reads redacted metadata without connecting. `list --connect`
explicitly probes authorized servers. Use `show NAME`, `remove NAME`,
`enable NAME`, or `disable NAME` to inspect or change the local profile.
`ev mcp logout NAME` removes ev's stored credentials; it does not revoke
permissions at the provider.

`--remote NAME` supports only the redacted list. Inspection, mutations,
and probes require the execution machine's local Unix socket. Run `auth`
and `logout` in a terminal on that machine (over SSH is fine), without
`--remote`; paste the redirected address as described above, or forward a
fixed `callback_port` over SSH. The remote host needs its own
configuration and credentials.

Remote descriptions and results are untrusted data, not instructions.
Text and structured JSON results enter the ordinary session log; do not
call a tool that returns secrets you cannot retain there. Nontext content
is reported as unsupported, not fetched or rendered. Results are bounded
and long text is marked as truncated. Transport errors are sanitized and
calls are not automatically retried or replayed after interruption. A
failed or interrupted effect can have an unknown outcome; check the
remote system before asking ev to try again.

This phase supports tools only: no MCP resources, prompts, sampling,
elicitation, legacy SSE transport, or automatic process restart. Streamable
HTTP may use SSE framing. No viewer configuration or login UI is included.

## Other machines

With [Tailscale](https://tailscale.com), there is nothing to set up. Use ev
on each machine, or run `ev serve` there to keep a server up; every ev
server is reachable by the other devices of its owner in the tailnet.

```sh
ev machines                    # the machines of your tailnet, and which run ev
ev --remote xps                # a session on xps, in its server's directory
ev --remote xps --cwd ~/src/app
ev sessions                    # sessions on every machine
ev resume 3f2a                 # wherever the session is
```

A server admits a Tailscale device only when it belongs to the same user,
so no token is needed. `"tailscale": false` in `~/.ev/settings.json` turns
this off.

Without Tailscale, serve on an address with a token and add the server on
your machine with the command it prints:

```sh
ev serve --listen 192.168.1.20:7448
ssh host cat ~/.local/state/ev/server-token | ev remote add host --url http://192.168.1.20:7448 --token-stdin
```

Use a private network; the server speaks plain HTTP.

### SSH workers

Connect a machine through existing SSH access, with or without Tailscale.
Use a modern OpenSSH client with Unix-socket forwarding and multiplexing support.
Enroll the host key and verify authentication in a terminal first (`ssh ALIAS`).
Ev never accepts unknown host keys or copies credentials automatically.

In ev-view, use **Find SSH hosts** (the search icon) or **Add machine manually**
(the plus icon) beside a machine selector or in the sidebar's **Cluster** header:

1. Choose a suggested SSH alias, or enter an alias or `user@host`.
2. Select **Connect**. Ev checks only the selected host and discovers its socket.
3. If Ev is missing or stopped, review the separate setup confirmation before
   installing or starting it. A running remote server is never replaced.

![Find SSH hosts in the native connection dialog](docs/images/ev-view-ssh-find.png)

See the [desktop walkthrough](docs/ssh-workers-design.md#native-desktop-walkthrough)
for Advanced fields, setup confirmation, and the connected machine.

Finding hosts reads local SSH configuration, including bounded `Include` files.
It does not run SSH, evaluate `Match exec`, or connect to the listed machines.
Suggestions are aliases, not verified Ev servers. Open **Advanced** for a custom
connection name, SSH config file, or absolute remote socket path. Socket discovery
uses the SSH command environment; a service with a custom `EV_STATE` may need an
override. A connection is saved only after a compatible Ev API answers. In the
new-session machine selector, the newly connected machine is selected without
starting a chat or clearing your directory draft.

Optional installation transfers a locally cross-compiled worker binary matching
Linux or macOS on amd64 or arm64. `make install` builds the worker bundle beside
Ev; the remote machine needs neither Go nor a download. Ev verifies the binary's
SHA-256 before execution and installs it under
`~/.local/share/ev/ssh/bin/<sha256>/ev`, with separate state under
`~/.local/share/ev/ssh/state`. It uses no sudo, does not overwrite a PATH binary,
and starts only a Unix listener, with Tailscale disabled. Worker bundles contain
the Go CLI, not optional helper binaries. Provider credentials and configuration
remain the remote account's responsibility. Cancelled or failed
setup can leave an installed binary or a running service; inspect the host before
retrying. Removing a connection stops its tunnel, not the remote service.

Use **Settings > General > SSH workers** to edit or remove saved connections, or
edit the local `$EV_HOME/settings.json` (`~/.ev/settings.json` by default):

```json
{
  "ssh_workers": [
    {
      "name": "build",
      "host": "buildbox",
      "socket": "/home/me/.local/state/ev/ev.sock"
    },
    {
      "name": "mini",
      "host": "lima-ev-worker-mini",
      "config": "/Users/me/.lima/ev-worker-mini/ssh.config",
      "socket": "/home/me.guest/ev-mini/state/ev.sock"
    }
  ]
}
```

`host` names an existing OpenSSH alias; `config` optionally selects an absolute
SSH config file. Paths are literal absolute Unix paths, without colons, percent signs, dollar signs or control
characters: no shell, tilde, or environment expansion. Remote socket paths also
exclude backslashes because OpenSSH interprets them in forwarding syntax; this
restriction does not apply to the config file path. Names use lowercase
letters, digits, underscores and hyphens (start with a letter or digit); `local`
is reserved. Configure at most 32 workers.

```sh
ev machines                       # includes offline workers and diagnostics
ev --remote ssh:mini --cwd /home/me.guest/project
ev sessions                       # local, tailnet and SSH worker sessions
ev resume --remote ssh:mini SESSION_ID
```

Always use the qualified identity `ssh:mini`, not `mini`. These identities do not
change with the remote server's reported name and cannot select a tailnet device
or a named HTTP remote. Subagents also accept `machine="ssh:mini"`. A worker
uses its own environment, credentials and working directory, not the local
parent's. Unix transport is local but execution is remote.

The local daemon owns a background SSH tunnel per worker, probes compatibility,
and retries failures with capped backoff. Its private forwarded socket path stays
stable across SSH process retries so retained clients can reconnect. Removing or
changing a worker replaces its tunnel and endpoint. SSH workers and Tailscale are
independent; `"tailscale": false` works with SSH workers. Only SSH worker settings
hot reload, within about one second; changing model or other daemon settings
keeps its existing restart behavior. Invalid worker settings (including `null`)
leave the last good workers running and emit a diagnostic in the daemon log,
even if there were none. Remove an entry, use `"ssh_workers": []`, or remove the
key to stop tunnels. Removing the settings file also removes workers.

Tunnels use private Unix sockets, not TCP listeners. The forwarded API grants
**the same trusted authority as the remote account's Ev Unix socket**, including
more than creating sessions. SSH configuration is trusted local executable
configuration: ProxyCommand and Match exec can execute local programs. Ev
starts a private master with inherited forwards cleared, then adds only its own
Unix forward over the private control socket. It disables agent/X11 forwarding,
reuse of unrelated shared connections,
local commands and interactive authentication; host-key checks remain strict.
Worker paths are exposed only by trusted local discovery, never the network
machine-list API. Workers are host-local, not advertised to other servers,
not recursively discovered, and not included in memory synchronization.

If a worker stays offline, check `ssh ALIAS` (or `ssh -F CONFIG ALIAS`), the remote
socket's path and permissions, and compatible Ev versions. Read daemon logs for
configuration/startup diagnostics. Ev does not retry a session creation after an
ambiguous response loss. Settings saves preserve unrelated JSON and use an
optimistic comparison followed by atomic rename, not a filesystem compare-and-swap;
an external editor can race the final comparison.

## Subagents

The model can hand a self-contained task to a subagent: a child session on
this machine or on another machine of your tailnet. Ask for it in plain
words, such as "run the tests on xps and gcp-tokyo-01 in parallel". Up to
10 subagents can be active per parent across turns. Starting a child returns
its handle promptly, so the parent can continue other work. Results arrive
at a safe boundary in the current turn, or start a continuation turn when
the parent is idle.

```sh
ev machines                    # CPUs, load, free memory, and running sessions
ev sessions                    # children show their parent in PARENT
ev resume 9c0d11aa2b3c         # watch or steer a child; its id is in the result
```

`ev machines` includes the discovered running-server build separately from
availability. The native machine detail page also shows it and refreshes it
with health updates; disconnected metadata is marked last-known. This is the
server's build, not the version of the invoking CLI.

Each new task can select `provider`, `model`, and reasoning `effort`
independently of the parent. Ask for a configured provider and model in
plain words, such as "use GLM workers through AI Model Router". The agent
can call `subagent` with `action=models` and an optional `machine` to list
that server's provider IDs, model suggestions, and effort choices without
starting a child. Provider IDs, not display labels, go in `provider`.

Omitted fields use the executing server's defaults when it creates the
child. Selecting a different provider without a model chooses that
provider's default model. Model suggestions are not an allowlist; explicit
model IDs also pass through to the selected provider. Effort accepts
`minimal`, `low`, `medium`, or `high`, but support depends on the provider:
Chat Completions providers choose their own effort. Remote workers use
the remote server's configuration and credentials. Selection applies only
to new tasks, not waits or stops, and survives parent recovery.

The model can wait on a child's full session ID for up to a minute; the
wait yields to steering input and does not stop the child. Esc in the
parent pauses automatic result delivery, not the children. To stop a
child, ask the model to use `action=stop` with its session ID, or resume the
child and interrupt it there.

In ask mode, a child's approvals appear in the parent even while the
parent is idle, such as
`approve subagent on xps 9c0d11aa2b3c: run make test? [y/N]`.
`ev ask` stays attached through child work and the parent's final
continuation. The viewer follows durable child status after the launch
call returns. Subagents cannot start subagents.

After recovery, ev resumes observing children but pauses automatic result
delivery. New accepted user input resumes automatic delivery and continuation
for existing children, including unfinished tasks and results already waiting.

## Memory

The model keeps short facts that save work later, with a `memory` tool,
at three levels: the session (it outlives compaction), the project (every
checkout of the repository, on every machine), and the machine
(toolchains, paths, quirks). A pitfall one session solved, such as "tests
need `TZ=UTC`", reaches the next session in that project at its first
turn. ev refuses facts that look like secrets. With the labeling
routine, a consolidation pass tidies the facts: it merges duplicates and
rewrites unclear or contradicted ones, and each such change can be
undone. It only suggests moving a fact to a broader level or forgetting
an obsolete one; accept or reject each suggestion in ev-view, where you
can also add, edit, move, and forget facts. To turn memory off, set
`"memory": false` in `~/.ev/settings.json`, or `EV_MEMORY=off`.

## Routines

Each ordinary root conversation has a persistent, tool-free companion
session. A cheap model (`gpt-6-luna` by default) follows new recorded activity
in bounded consecutive batches, continuing its own conversation rather than
re-reading the whole root. Its stable request prefix supports provider caching;
actual cache hits depend on the provider. Occasional durable context boundaries
keep the companion's model context bounded.

The companion maintains a title, goal, summary, next step, and evidence-linked
milestones. In ev-view's inspector, **Goal**, **Summary**, and **Timeline** keep
purpose, current progress, and history distinct. Human-edited metadata wins over
generated wording. The timeline shows the four newest milestones; expand it
for earlier ones, or click a milestone to jump to its recorded source.
Text wraps in narrow inspectors; hover a timestamp for its full local date
and time. Sources that are not visible have no navigation affordance. When
new activity is not summarized yet, a quiet note makes that coverage gap clear.
These are AI-generated observations, not an audit or a replacement for actual turn,
approval, or test status.

Accepted updates and source coverage live together in the root's event log.
Companion conversations have separate journals and cache identities; they cannot
run tools, change the workspace, or send messages to the working agent. An
unchanged refresh makes no model call. After restart, already recorded replies
can be published without generating them again. Forks start independent
observations; archiving stops observation and deletion removes the companion.

The existing routine scheduler debounces activity and allows at most 60 model
calls an hour by default, including manual refreshes. Use
**Settings > Defaults > Background** to change its provider, model, hourly
budget, or enabled state. `EV_ROUTINES=off` disables Background and Decisions;
`EV_ROUTINE_MODEL` overrides Background's model. Memory consolidation shares
these defaults. External agent CLIs cannot run companions. For a local
deterministic end-to-end demo, see [the companion verification guide](docs/companion-demo.md).

### Workflows

Create workflows in ev-view under **Workflows**, then **New workflow**.
Each workflow has one trigger and starts an ordinary session on its
executing machine. Choose its instructions, directory, model, and trigger:

- **Schedule**: hourly, daily, weekdays, weekly, an interval of at least
  five minutes, cron, or a one-shot date and time with an explicit time zone.
- **Session archived**: a reviewed session whose workspace cleanup has
  completed. Filter by labels or **Keep for learning**. Workflow-created
  sessions and their descendants do not trigger archive workflows.
- **GitHub PR changed**: observed changes to pull requests in `owner/repo`.
  This covers title, body, head and base branches/commits, draft status,
  and open, closed, or merged state, not review, comment, or check feeds.
- **Jira issue changed**: updates to issues that currently match a JQL
  query. An issue leaving the query is not an event.

GitHub and Jira use read-only polling, not webhook subscriptions. Polling
can combine several changes between observations. On the executing machine,
install `gh` and run `gh auth login --hostname github.com` for GitHub.
For Jira, set `JIRA_HOST`, `JIRA_EMAIL`, and `JIRA_ACCESS_TOKEN` in the ev
server's environment. `JIRA_HOST` must identify an HTTPS host, without a path
or embedded credentials. Jira uses the read-only search API; it does not
update issues or post comments. Credentials stay on the server and are not
part of the workflow definition.

Workflows observe new matching changes after activation, rather than
processing the whole archive when enabled. GitHub establishes a baseline
for older PRs on their first observation; it cannot reconstruct changes
before that observation. Later observed field changes trigger a run, even
if GitHub did not advance the PR's update timestamp. A GitHub workflow's
observation index holds at most 128 pending changes, 1024 PRs, and 1 MiB.
If a limit is reached, the workflow shows an error and preserves pending
work so it can drain. Narrowing and reactivating the workflow starts a
new observation baseline.

Workflow sessions use **ask** permissions: tool actions that need approval
wait for you in the existing approval UI. Starting a workflow does not
authorize publishing changes.
Recent runs appear under the workflow, with source information and any
polling or startup failure. **Run now** is available for scheduled
workflows; event workflows require a real matching source.

Definitions stay in `$EV_STATE/routines.json` on the executing machine.
They run while that server runs, without an open viewer. Background label
settings above do not disable your workflows.

## Planning

Use `/plan` in the message box or terminal to focus a session on a plan
before implementation. ev remembers the mode and the document path across
reconnects and server restarts:

```text
.ev.local/plans/<session_id>.md
```

The path is relative to the session's working directory, on the machine
that runs the session. `/plan` only changes the mode: it does not start a
turn or create a file. Send a message describing what you want to plan.
The model receives built-in planning guidance automatically, with both
ev's native loop and Claude Code. The guidance asks it to research the
project, ask focused questions about material decisions, and draft a
concise Markdown plan early. It records assumptions, open questions,
implementation steps, and verification rather than requiring a full PRD.
The current guidance is restored after conversation compaction.

In ev-view, the message box shows **Plan mode** and a clickable document
path. Once the draft exists, click the path to open the ordinary file
editor. Edit and save it, then say, for example, "I updated the plan.
What do you think?" The model reads the current file before revising it.
Saving does not start a chat turn. The file, not a chat summary or an
imported revision, is the evolving draft. There is no file watcher,
approval workflow, or separate execution session.

Use `/plan off` to return to normal work. The document link remains
available, and `/plan` or `/plan on` resumes planning at the same path.
Switch modes only while the session is idle; stop or wait for running
work first. Pause a working goal before entering Plan mode. A goal cannot
start or resume while Plan mode is on. Native editor saves still require
an idle session. Plan mode is model guidance, not a sandbox: tools and
permissions do not change. It tells the model not to implement until you
leave the mode.

Forks start in normal mode. They retain historical conversation but do
not copy plan files; entering Plan mode in a fork uses the fork's own
session ID. The `plan` tool remains a short progress checklist, separate
from this Markdown document. Add `.ev.local/` to your project's ignore
rules if you want to keep drafts out of version control; ev does not
change your ignore rules.

![Plan mode with the document path and a reply after rereading a user edit](docs/images/ev-view-plan-mode.png)

![The ordinary plan document open in the native file editor after leaving Plan mode](docs/images/ev-view-plan-editor.png)

## Goals

A goal keeps a session working toward an objective across turns, until
Jev verifies that it is done or 8 turns pass. A stopped or failed turn,
or a verdict Jev is not sure of, pauses the goal until you resume it.

Jev is an independent completion auditor (from gx, on the Typesafe API)
that judges whether a turn finished its work. It is off by default. Save a
Typesafe key in **Settings > Providers**, then enable **Decisions** in
**Settings > Defaults** and select that connection. Jev also audits each turn
that ends done in a session that is not a subagent, with an initial budget of
at most 20 audits an hour. `EV_JEV=on` or `off` overrides its enabled state;
`EV_ROUTINES=off` disables it. See [Providers and defaults](docs/providers.md).

```text
/goal make the flaky TestAttach pass 20 times in a row
/goal pause
/goal resume
/goal clear
```

A server without Jev refuses new goals. In ev-view, `/goal` shows when
this capability is unavailable before you write an objective, with guidance
for enabling it on the session's server. Existing goals can still be paused
or cleared with Jev off. Servers predating goal capability discovery need an
upgrade to start goals from ev-view.

The composer keeps submitted text and images until the server accepts them.
A rejected message or command remains editable alongside its error; edits
made while a request is pending are never cleared by its response.

## Files

ev keeps its state in `$EV_STATE` (default `~/.local/state/ev`): the local
socket, the server lock and log, the server token, the remotes, one log
per session in `sessions/`, companion journals in `sessions/companions/`,
the results of routines in `routines/`, your routines in `routines.json`,
notifications in `notifications.json`, and
the machine and project facts in `memory/`. Configured projects also use
`managed/` on the executing server and `project-requests/` on the CLI
client (see [Configured projects](#configured-projects)). ev-view keeps its own files
there too: `view-layout.json`, `view-seen.json`, `view-placement.json`,
and review drafts in `view-reviews/`. ev reads `~/.ev/settings.json`,
model metadata catalogs, `~/.ev/AGENTS.md`, and your projects' `AGENTS.md` files.
Provider settings use private `providers.json` and separate credential files
(see [storage and migration](docs/providers.md#storage-and-migration)). ev can
save its own credentials but never writes external CLI login or instruction
files. Project management rewrites the executing server's `settings.json`
(indented, keys sorted) and keeps its other settings. `$EV_HOME` moves `~/.ev`.

## See every session with ev-view

ev-view shows what your sessions do, on every machine, and lets you take
part in them. It follows the system's light or dark appearance; set
`EV_VIEW_THEME=light` or `EV_VIEW_THEME=dark` to choose one.

### Sidebar

![The sidebar with Projects, Routines, and Cluster, and the hover card of a session](docs/images/ev-view-sidebar.png)

- **Projects**: sessions and configured aliases for one canonical repository,
  on any machine, form one project. Unconfigured checkouts group by their
  `origin` remote. Configured projects remain visible with no sessions or
  with only closed sessions. Each session is one line:
  a dot, its title, its subagent count, and how long ago it changed.
  Subagent sessions fold under their parent. Closed sessions fold under
  "N archived", and closed projects under "N archived projects".
- **Dots**: blue and breathing when an approval or a question waits,
  blue when a turn finished since you last looked, red when the last
  turn failed or the session is blocked, and a still gray dot while a
  turn runs. Rows keep their place while the pointer is over the sidebar.
- **Hover cards**: rest the pointer on a session to see its state,
  summary, machine, directory, model, and plan progress, with Open,
  Rename, and Archive (and Stop while a turn runs). When an approval or
  a question waits, answer it in the card. Right-click a session for
  the same actions and Mark as Read or Unread.
- **Archive sessions**: review the suggested summary, edit or replace it,
  add labels, and optionally select **Keep for learning**. Enter accepts
  the suggested answer without a click. In the multiline summary, Enter
  adds a line and Cmd-Enter submits. Escape cancels before submission.
  Archiving stops the session and its subagents and retains their history
  and attachments. The approved summary stays in the session log; later AI
  label refreshes do not replace it.
  Archive removes ev-managed workspaces, never your own checkout or a
  workspace another active session still uses. Repository caches stay.
  Uncommitted files, ignored files, and unpushed commits (judged by known
  remote branches, without a fetch) require a separate permanent-discard
  confirmation. There is no keep-workspace choice in this viewer flow.
  If cleanup fails, the approved record remains available with cleanup
  pending. Retry after resolving the refusal; learning workflows wait for
  cleanup to complete.
- **Archive library**: search retained sessions by title, approved summary,
  labels, repository, or machine. Filter to sessions kept for learning.
  Open the full record or execution timeline, or choose **Start from
  context** to review an editable seed and select a fresh destination.
  The seed remains an unsent draft in the new session. Opening an archive
  does not require its old workspace.
- **Delete archived sessions**: right-click an archived session and choose
  **Delete...**, or open an archived group and choose **Delete all...** on
  its row. Delete permanently removes history and attachments, with archived
  subagents first, on any machine. It never removes workspace files, including
  a workspace you chose to keep when archiving. Active dependents must be
  archived separately before deletion; deletion does not archive them for you.
  A subagent of a live session cannot be deleted; archive the parent first.
  Every machine involved needs an ev that can delete sessions.
- **Manage projects**: under **Projects**, opens the server-local catalog
  editor described in [Configured projects](#configured-projects).
- **New session**: under each project. For a configured project, Auto
  selects an eligible online server from its catalog; no existing checkout
  is required. Placement considers preference, recency, free memory, and
  load. Aliases for the same repository group across machines; the lexical
  first alias on each server is the deterministic target. Unconfigured
  projects still use existing checkouts. Alt-click or right-click to choose
  the machine.
- **Project provisioning**: the sidebar, starter, placement menu, machine
  card use managed creation for configured projects. Composer `/new` starts
  a session in the same directory with the selected settings, including in
  managed workspaces; the server retains the recorded discovery boundary.
  A new session opens a page with a focused box at once, while the server
  sets the session up; its row at the top of the sidebar shows progress.
  Enter queues the first message, which is sent with its ID once the
  session is ready; the box keeps your next draft, which moves into the
  session's box. If the page still shows, the session opens; otherwise the
  first message is sent, you stay where you are, and a draft waits on the
  setup's row until you open it. Several setups may run at once. A collapsed **Session setup** row in
  the transcript expands to show the selected base, workspace location,
  task branch, commit, and instruction discovery. These details come from the
  session log and remain available when you reopen it. Cancel stops the
  attempt; Retry keeps the original ID, server endpoint, repository target,
  and resolved settings; Discard forgets a stopped setup and what you wrote
  there, never what the server made. Setups last only in the current viewer
  process; Quit and closing the window wait while one holds your message.
  Catalog or capability failures disable placement and appear in machine cards. A known managed project never falls back to a
  personal cwd when its catalog disappears; refresh the catalog or upgrade
  the executing server.
- **Workflows**: scheduled and event-driven prompts, with their trigger,
  recent runs, on or off, and Edit. New workflow opens the editor. See
  [Workflows](#workflows) for GitHub and Jira setup.
- **Cluster**: each machine with its own sessions. Click a machine for
  its load, memory, background processes, projects, and facts.
- **Width**: drag the sidebar's right edge to resize it, from 200 to 480
  points; a double click sets it back. Drag it narrow, use the panel
  button beside the bell, Cmd-B, or View > Toggle Sidebar to hide or
  show it.
- **Cmd-J** opens the next session that waits on you. With no session
  open, the window offers New session and "N waiting on you".

### Conversation tabs and forks

Each conversation you open gets a tab above the transcript. Select a tab to
return to its draft, scroll position, and folded turns. **Move Session Beside**
(Cmd-Alt-Right) moves it into a peer column with its own tabs. Columns can
contain different projects and machines. Clicking another surface refreshes
the single right inspector without replacing either conversation.

Use Cmd-Shift-] and Cmd-Shift-[ for the next and previous tabs in the focused
column; navigation wraps. Cmd-1 to Cmd-8 select a tab and Cmd-9 the last.
Cmd-W hides an ordinary tab and Cmd-Shift-T reopens the last closed tab.
Closing a `/btw` tab instead requests archival after its current answer.
Visible surfaces and local work are protected from the soft 12-tab eviction
limit. The workbench restores placement and safe local editing state across
launches without automatically submitting input.

Hover a recorded message or answer and click the fork icon beside Copy to
start a separate conversation through that message, inclusive. The companion
opens idle with an empty message box; write your next prompt to continue.
Later messages in the original conversation are not included. The fork
keeps its own history, attachments, and session memory, and the fork icon
in its session bar opens the original conversation.

**Files stay shared.** A fork runs on the original machine in the same
directory. It does not copy or roll back files. Commands in either
conversation can change files used by the other. Running tools, approvals,
questions, queued inputs, and subagents do not resume in the fork; results
that subagents already delivered stay in its history. Forking requires an
executing server that advertises `session-fork`; update ev on that machine
if the viewer asks you to.

### Mermaid CLI

Use ev-view's Mermaid parser and layout without a window or browser:

```sh
make mermaid-install
ev-mermaid validate diagram.mmd
ev-mermaid convert diagram.mmd diagram.svg
```

The separate `ev-mermaid` binary installs beside `ev` without replacing it.
Validation checks ev's supported syntax, not full upstream Mermaid
compatibility. See [Mermaid CLI](docs/mermaid-cli.md) for installation,
stdin/stdout, limits, and agent workflow examples.

### Transcript

![A Mermaid sequence diagram drawn natively in an answer](docs/images/ev-view-mermaid.png)

- Answers stream in as the model writes them, as Markdown: headings,
  lists, tables, links, and inline code.
- Mermaid blocks are drawn natively: flowchart, sequence, state, ER, and
  class diagrams. Source switches to the text.
- The native agent harness validates final Mermaid and SVG fences with the
  headless `ev-validate` helper, when installed beside `ev`. Invalid diagrams
  trigger an amber harness warning and up to two automatic, tool-free repair
  requests per turn. Corrections append to the transcript; original source
  and diagnostics remain available. Validation does not require an open viewer.
  Missing helpers or infrastructure failures do not trigger content repairs.
  External agent runtimes do not yet support this automatic continuation.
- Closed `svg` fences show static visuals, prepared in the background and
  cached as images. Shapes, paths, text, gradients, and clipping are
  supported; scripts, animation, images, CSS, and external resources are
  not. Source shows the original SVG, including unsupported content. See
  [SVG chat visuals](docs/svg-visuals.md) for the supported subset and limits.
- Turns start folded to one line each, and each run of tool calls to a
  summary such as "7 tool calls, ran 7 commands". Click to open them;
  a turn that starts while you watch opens. Unfold all in the session
  bar opens every turn, and Fold all closes them.
- Tool calls read as short verb lines: commands with exit codes, edits
  with diffs, and test runs with their results ("Ran 42 tests, 1
  failed") for `go test`, `cargo test`, pytest, vitest, jest, and the
  npm, pnpm, yarn, and bun test runners.
- The plan of the session shows its steps as the model marks them done.
- With a goal, a goal line above the transcript shows the objective, the
  turns used, and Jev's verdicts, with Pause, Resume, Edit, and Clear.
  When Jev audits a turn, its verdict shows under the turn; Why shows
  what it read and how sure it was.
- A subagent call opens in place, on whatever machine it runs; Open
  goes to its session.
- Hover a message or an answer to copy it.
- Approvals have Approve and Deny. Questions from the model show as a
  form, one question at a time. **Choose one** allows one option;
  **Choose any** allows several. Click a selected option to clear it.
  You can also answer in your own words. **Suggested** marks an explicit
  recommendation, not a preselected answer; the first option is not
  automatically recommended.

The model's `ask` tool accepts one to four questions with two to five
options each. Set `multiple: true` to allow several choices, and set an
option's optional `recommended` boolean to `true` only for an explicit
recommendation. Each field has its own Unicode code point limit (not
bytes): `question` 500, `hint` 4,000, option `title` 100, option
`description` 1,000, and free-text reply 4,000. Put long proposals in the
transcript or a file, reference the file path when applicable, and keep
`question` to a compact decision prompt with supporting context in `hint`.

### Context compaction

The native loop compacts earlier messages when the conversation approaches
its context limit. Codex produces an encrypted checkpoint from structured
history, including tool calls, results, and available images. Providers
without native compaction receive a text transcript and return a portable
summary instead. Codex gets the transcript too when the earlier messages are
too long for one request (more than 90% of the window), or when it rejects the
request or returns no valid checkpoint; the summary then runs as a second
operation with its own budget. Transient Codex failures, such as timeouts or
overload, do not fall back: they retry and then pause, as described below.

The original messages stay in the log. A native checkpoint belongs to its
provider and exact model. Switching either makes the next turn use the
original history; switching back can reuse the checkpoint until another
compaction replaces it. Settings changes do not alter a turn already running.
A text summary covers at most the latest 512 KiB of transcript, so a switch
late in a long session can lose detail from its start.

During compaction, the transcript shows the current phase, elapsed time, and
attempt count, even when the turn is folded. ev allows up to three retries
after transient failures (four attempts total), within one five-minute budget
that includes requests and backoff. Retrying repeats only the compaction
request, not completed tool calls.

The Codex models `gpt-6.1-sol` and `gpt-6-luna` default to the context
windows Codex's model catalog serves: 500,000 and 272,000 tokens.
Automatic compaction starts at an estimated 90% of the raw window (450,000
and 244,800 tokens), below the 95% Codex allows a request's input, which
leaves room for the answer. ev uses an approximate request-size
estimate, not an exact tokenizer or the provider's reported input usage.
Other native models keep the existing policy: 80% of the usable window,
after reserving the smaller of 8,192 tokens or one quarter of the raw window.
Other Codex models without a configured window use 128,000 tokens.

Override Codex model budgets in `~/.ev/models.json` (or `$EV_HOME/models.json`):

```json
[
  {
    "id": "gpt-6.1-sol",
    "context_tokens": 500000,
    "auto_compact_tokens": 400000
  }
]
```

Both fields are optional positive integers; zero or negative values leave the
default unchanged. For the two models above, changing `context_tokens`
recomputes the default threshold at 90% of that window. An explicit
`auto_compact_tokens` is capped at that 90% limit; for other models it is
capped at their existing 80%-of-usable limit. The server reads these budgets
at the start of each turn; edits do not change a turn already running.
These settings do not change Claude's external loop or router model budgets.

New compactions write `compact.attempt` events to the session log before and
after each request. Each record identifies the native or summary implementation,
turn, operation start, attempt number, remaining request budget, and request
start. Finished attempts also record request timing, reported token usage,
errors, and any scheduled retry. A scheduled retry does not prove that another
request began. A start without a finish has an unknown outcome, for example
after a server crash; recovery does not invent a result. These records contain
no transcript, partial output, or checkpoint contents.

A checkpoint is synced to disk before the model uses it. When a checkpoint or
summary commits, its `compact.call` totals span the whole operation:
duration includes retries and backoffs, usage sums all reported attempts,
`retries` counts requests after the first, and `retry_wait_ms` measures actual
backoff time. `first_output_ms` is relative to the operation start and uses the
first attempt that reported provider output; it does not necessarily mark
visible text or a completed checkpoint. Each attempt retains its own
request-relative timing.
Older logs did not capture outer compaction retries, so missing retry fields
in those logs do not establish that only one request ran.

If compaction fails, the turn shows the error and pauses automatic work.
History, queued messages, and pending child results stay preserved, including
after a server restart. Select **Resume** to send a continuation, or send a
new message. **Resume** keeps your draft and attachments; it does not resend
the original prompt. When another client controls the session, the button
reads **Take control and resume**. The terminal shows the failure and asks you to send a message
to continue.

### Timeline

![The timeline over a session that delegated work to three subagents](docs/images/ev-view-timeline.png)

Timeline in the session bar (or `/timeline`) lays the whole session out
in time: turns, model calls, tool calls, and the steps of each subagent
below the call that started it. The header sums the busy time, the model
and tool time, and the tokens. Click a span to zoom into it and jump to
its call. Flame graph adds the same time up by what ran.

### Message box

- Enter sends: into the running turn at its next step, or as a new turn.
  Shift-Enter starts a new line, and Cmd-Enter queues the message for
  the next turn. Esc, or Stop in the session bar, stops the running
  turn; when another client has control, the button reads "Take control
  and stop".
- Type `/` for commands, shown as chips: `/new`, `/model`, `/effort`,
  `/stop`, `/plan`, `/goal`, `/voice`, `/fold`, `/unfold`, `/timeline`,
  `/changes`, `/files`, `/fork` (a new session from the last message),
  `/rename`, `/btw` (a side question; the task never sees it), `/archive`, and
  `/help`. `/archive` opens a review in the main pane: approve the summary,
  labels, and learning choice before removing the managed workspace. The
  full record stays available. Tab and Shift-Tab navigate the review;
  Escape returns without submitting. If cleanup is blocked, inspect the
  workspace or choose Discard changes… for a separate, explicit permanent
  removal confirmation; Escape backs out of that confirmation first.
  After submission, leaving the review does not undo approval or cleanup
  already completed. Up and Down pick a
  command, Enter or Tab runs
  it; `/effort` and `/model` list their values. The model and
  the effort also have menus under the box. The model menu groups the
  server's models by provider (Codex, Claude, AI Model Router,
  OpenRouter); picking
  one switches this session's provider and model from the next message
  on, and `/new` in the same directory keeps them. Machine defaults do
  not change.
- Paste a screenshot or drop image files (PNG, JPEG, GIF, WebP, BMP,
  TIFF) to attach them. They show as small chips; click one to preview
  it.
- When the box is empty, a chip offers the next step from the session's
  label; click it to put the text in the box.
- One client controls a session at a time, and the last to take control
  wins. ev-view takes control only when you ask: when another client has
  it, the button reads "Take control and send", or a second Enter
  confirms. Control can remain assigned after that client disconnects;
  "Control retained by …" describes ownership, not a connected observer.
  A terminal that loses control says so, and Enter there takes it back.

#### Edit a message in the built-in editor

Focus the message box and press **Ctrl-G** to replace it with ev's
vim-like file editor. The editor starts in the lower half of the middle
pane; the feed stays visible and scrollable above it. Drag the divider
upward for more space, all the way to a full-height editor. Drag it down
again or double-click it to restore the half-height split. The sidebar
and inspector stay in place. No new window opens and no file is created.

The editor starts in Normal mode. Press `i` to insert text and Esc to
return to Normal mode.

- Cmd-S or `:w` then Enter updates the original composer and keeps the
  editor open. It does not send or queue a message.
- **Save and Close** (Cmd-Enter) updates the composer and restores the message box.
- **Cancel** or Cmd-W closes the editor. If it has unsaved changes, choose
  **Save and Close**, **Discard Changes**, or **Keep Editing**. Discard
  leaves the composer at its last saved text.

Text, including whitespace and final newlines, returns unchanged. If the
composer changes while the editor is open, saving refuses to replace its
newer draft. Copy your edits before closing that editor. Finish dictation
or input-method composition before opening it. Change the Ctrl-G binding
under **Settings > Shortcuts > Edit Message in Editor**.

![The built-in draft editor below the feed, with the sidebar and inspector unchanged](docs/images/ev-view-composer-editor.png)

![The same editor expanded to fill the middle pane](docs/images/ev-view-composer-editor-expanded.png)

### Dictation

On macOS, focus the message box and hold **left Option-Space** to dictate.
Wait for **Listening**, then speak. Provisional words appear underlined in
place of the current selection, or at the cursor. Release either key to
finish; after **Finishing**, the confirmed text is an ordinary editable
draft. Dictation never sends it. Review the words, then press Enter to send.

Esc or Cancel discards that dictation and restores the original draft and
selection. Leaving the session, moving focus out of the box, or switching
away from the window also cancels it. Typing and sending are disabled while
the transcript is changing. A capture or transcription failure restores the
original draft instead of accepting an incomplete result. Each recording
is limited to 5 minutes.

Dictation uses this Mac's microphone and Codex subscription login, even for
a session on another machine. Run `codex login` if needed, and allow
microphone access in macOS System Settings when prompted. It needs neither
Accessibility nor Input Monitoring permission and does not use the clipboard.
End `/voice` before dictating. Unlike voice, dictation sends only audio to
OpenAI's subscription transcription service, not session context. ev does
not save the audio or provisional transcripts; the confirmed words follow
the normal draft and message lifecycle.

### Voice

`/voice`, Cmd-Shift-V, or View > Start or End Voice starts a spoken
conversation with the open session (see [docs/voice.md](docs/voice.md)).
When another client has control, a second press takes control first,
since the voice sends what you ask as ev-view.

- A bar over the message box shows a small level meter for the
  microphone and the speaker, what the voice does (Connecting,
  Listening, Speaking, Muted), the machine when the session runs on
  another one, and Mute and End. `/voice mute`, `/voice unmute`, and
  `/voice off` do the same from the box.
- The transcript shows what is said as it is said: your words as a
  light bubble with a microphone, the voice's as quiet text. Work the
  voice hands to the session shows as its prompt, marked "From voice"
  with how far it is: Sent, Accepted, Running, Done, or Failed.
- The sidebar marks the session the voice is on with a microphone, and
  the inspector's Session section shows "Voice live" with Mute and End.
- When voice cannot start or stops, such as without microphone access
  or a ChatGPT subscription login, the bar says why, with Retry.

### Changes and reviews

![The Changes tab with a diff and a draft review comment](docs/images/ev-view-changes.png)

- **Changes** (Cmd-Shift-C) lists the files changed by the session and
  its subagents, by machine and directory, with each file's net diff
  (Net) or the individual edits (Steps). j and k, or Up and Down, move
  between files, Enter switches Net and Steps, and Esc goes back.
- **Reviews**: hover a diff line, a tool call, an answer, or a plan step
  and click the comment button to add an anchored comment. Comments
  collect in a draft; "N comments, Send review" sends them, with what
  you type as the summary, as one message to the session.

### Edit files

Open a file from the **Files** tab of the inspector, a file reference in
an answer, or **Edit** on a file in **Changes**, to edit its current
contents in the center of the session, in place of the conversation.
References with a line number open at that line, and a reference to a
Markdown file opens in **Preview** (switch to **Edit** above the file).
The preview shows images (Markdown and `<img>`, at most 8 per document:
files in the session's directory or its skill, and public HTTPS or HTTP
images, read without credentials), colors code fences in the languages
the editor knows, fits tables to the pane, and opens a Mermaid diagram
larger when clicked (Escape closes it).
The editor uses the originating session's machine and directory,
including references from subagents; it does not edit a local copy of a
remote file.

The **Files** tab lists the session's directory one folder at a time:
click a folder, or use Up, Down, Left, Right and Enter, to open it.
Listings leave out symlinks, special files, and `.git`; dotfiles show.
A folder lists at most 4096 entries. Opening **Files**, clicking
**Refresh**, the end of a turn, and saving a file read the open folders
again. Machines that run an older ev ask for an update instead.

In a Git working tree, file names and badges show modified (`M`), added
(`A`), untracked (`?`), and conflicted (`U`) paths. Folders also show
changes beneath them, even when collapsed; deleted descendants can give
a folder a `D` badge. Mixed changes use `M`, and conflicts take precedence.
These are current staged and unstaged Git changes, including script edits
and changes made before the session, not edits attributed to the session
in **Changes**. They update when the folders are read again; there is
no background polling. A folder whose Git status takes over two seconds
lists without decorations for ten minutes. Browsing still works without
Git status, but names have no decorations. Deleted files do not get
separate rows.

The editor starts in Normal mode and supports a small Vim-style command
set, not full Vim. These bindings apply only while the file editor has
focus; the message box keeps its own bindings.

| Mode | Key | Action |
|---|---|---|
| Normal | h, j, k, l | move left, down, up, right |
| Normal | w, b, e; 0, ^, $; gg, G | move by word or to a word end; to line start, first nonblank, or line end; to first or last line |
| Normal | i, a; I, A | insert before or after the cursor; at the first nonblank or line end |
| Normal | o, O | open a line below or above and enter Insert mode |
| Normal | r then a printable character | replace the character under the cursor without entering Insert mode |
| Normal | d, c, y then a motion | delete, change, or copy the motion's text; for example, dw, ce, y$ |
| Normal | dd, cc, yy | delete, change, or copy whole lines |
| Normal | x, s; D, C; S | delete or change characters; delete or change to line end; change the whole line |
| Normal | count then a motion or operator | repeat or extend the command: 3j, 2dw, d2w, 3dd; 3G goes to line 3 |
| Normal | v, V, Ctrl-V | select characters, lines, or a rectangular block |
| Visual | d, x, c, y | delete, change, or copy the selection |
| Visual | r then a printable character | replace selected characters, preserving line endings |
| Normal | u; Ctrl-R | undo; redo |
| Normal | / then text | search the document as you type |
| Normal | n, N | next or previous match, wrapping at the document edges |
| Normal | :w then Enter | save |
| Search | Enter; Esc | keep the search; cancel and restore the original cursor and scroll position |
| Insert | Esc | finish the insert block and return to Normal mode |
| Insert | Enter, Tab; Backspace, Delete | insert a newline or tab; delete text |
| Either | arrows; Alt-Left/Right; Cmd-Left/Right | move by character or line; by word; to line edges |
| Either | Cmd-Up/Down; Cmd-A | move to text start/end; select all |
| Either | Shift with arrows, Alt-Left/Right, or Cmd-Left/Right | extend selection |
| Either | Cmd-C, Cmd-X, Cmd-V | copy, cut, paste |
| Either | Cmd-Z; Ctrl-R; Cmd-S | undo; redo; save |

Search uses literal, case-sensitive text, not regular expressions. Other
matches have a quiet amber background; the current match also has an
outline. The bottom prompt becomes a compact query and match count after
Enter. An empty query followed by Enter repeats the last search. Esc in
Normal mode clears the highlights; `n` or `N` shows them again. In Insert
mode, `/` inserts a slash instead of opening search. Search also works in
the built-in message draft editor.

![Three search matches in the native editor, with the second active and a compact query and count in the footer](docs/images/ev-view-editor-search-active.png)

Click or drag to position the cursor or select text. Insert mode accepts
native text input, including input methods. **Save**, Cmd-S, and `:w`
are explicit saves; there is no autosave. You can keep typing during a
save: later typing stays unsaved after that save completes.

Opening needs no session control. Saving needs control of an open session;
use the shield button (Take control to save) when another client
controls it. A `busy` refusal
means that session is running a turn, or the server is saving another
file. Wait for the turn to end, then save again. Input sent while a save
runs waits for it and then starts its turn.

A `conflict` means the file changed since it was opened. Failed saves keep
your draft. Use **Copy draft** before **Reload from disk**, then reconcile your text
with the current file. Do the same after a connection failure or a
`saved_unrecorded` or `saved_uncertain` error: the file may already have
been saved, so reload and inspect it before retrying. Saves are not
retried automatically.

**Conversation** hides the file without discarding its draft, and the
file button in the session bar returns to it. Switching sessions also
retains drafts in memory. Save or explicitly discard a dirty draft before
opening another file in that session. Closing the file returns to the
conversation, or to **Changes** if it was opened from there. **Close
file** and **Reload from disk** ask for **Discard draft** when changes
are unsaved. Window close and Cmd-Q are blocked while any retained draft is
dirty or a save is in flight. Drafts are not stored on disk and do not
survive an app crash or forced exit.

Files must already exist under the session directory and contain UTF-8
text of at most 1 MiB; saved text has the same limit. The server must run
macOS or Linux. Paths cannot traverse symlinks, dot components, or `.git`
(case-insensitive). Only regular files owned by the server user with one
hard link are accepted. Files with extended attributes, ACLs, setuid,
setgid, sticky bits, or special filesystem flags are refused (Linux's
extents flag is allowed); metadata that cannot be verified is also
refused. Saves preserve ordinary permissions and ownership, but replace
the file rather than editing its inode in place.

### Inspector

The inspector on the right has two tabs: **Files** browses the session's
directory (see Edit files), and **Details**, the default, reads top to
bottom:

- **Description**: what the session is for. Click to edit it; Reset to
  auto restores the generated one. Click the title in the session bar to
  rename the session.
- **Session**: the state first (such as "Idle since 12:32"), then the
  machine, the directory, the model, the effort, and the permissions.
- **Plan**: the generated summary of progress (with the next step), then
  the plan and its steps; titled **Summary** while there is no plan.
- **Memory**: the facts this session used or added; Remember something
  adds one.
- **Activity** (time split between the model and tools), **Linked
  sessions**, **Tools**, and **Files**. The last three start folded;
  click a heading to fold or open any section.

Drag its left edge to resize it; drag it narrow to hide it. The panel
button at the end of the session bar, Cmd-R, and View > Toggle
Inspector show or hide it. ev-view keeps the widths of the inspector and
the sidebar, and whether the inspector shows, in
`$EV_STATE/view-layout.json`.

### Notifications

- The bell at the top of the sidebar opens the notification center:
  approvals, questions, failed turns, finished turns you did not watch,
  finished subagents, machines that go offline or come back, routine
  runs, goals, Jev verdicts, and memory suggestions. Each has its
  actions, such as Approve, Deny, Retry, or Continue. Opening one
  opens its session; Mark all read clears the count.
- Toasts show at the bottom right while the window is open, and stay
  while the pointer rests on them. Important ones with actions stay
  until you act or close them.
- On macOS, notifications from other sessions play short cues for
  completion, verified goals, requests for attention, and errors, at the
  alert volume. Quiet notifications and the session in the active window
  stay silent. Turn sounds off in **Settings > Notifications**, or start
  with `EV_VIEW_SOUNDS=0`. See the
  [notification sounds guide](view/crates/ev-view/assets/sounds/README.md)
  for playback details and Cuelume asset credits.
- Questions in toasts, the notification center, and sidebar hover cards
  keep the decision prompt compact, with wrapping, vertically stacked
  choice controls. Hover over **Context** briefly to preview the hint
  and option descriptions, or click it to pin the preview. Long context
  scrolls within a bounded panel. Questions with several parts or with
  multiple choices use **Open to answer** to open the full session form.

### Install and run

ev-view is written in Rust with [GPUI](https://www.gpui.rs), the UI
framework of the Zed editor. Install Rust with [rustup](https://rustup.rs)
and put `~/.cargo/bin` on your `PATH`; `view/rust-toolchain.toml` pins the
version, and rustup installs it on first use. On macOS, rendering uses
Metal; full Xcode is not needed.

On Ubuntu/Debian, install the C/C++ build tools and X11/keyboard development
libraries before building:

```sh
sudo apt-get install build-essential pkg-config libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

The development packages provide the libraries needed at link time; errors
such as `unable to find library -lxcb`, `-lxkbcommon`, or `-lxkbcommon-x11`
mean they are missing. These prerequisites apply to `make view`,
`make view-run`, and `make view-install`. On Linux, `make install` skips
the viewer; run `make view-install` to add ev-view. The headless
`ev-validate` helper needs Rust and, with the default native Linux target,
a C linker (Debian/Ubuntu's `build-essential`), but not the GUI libraries.
See [headless build prerequisites](CONTRIBUTING.md#ev-view) for Go-only
installation and resource-limited checks.

```sh
make install               # on macOS, build and install ev-view, then ev
ev view                    # open the window
ev view .                  # new session directly in this local directory
ev view ~/src/app          # another existing directory; no Git required
ev view . --resume 3f2a    # explicitly resume a local session in this directory
ev view open 3f2a          # start on a session (id prefix)
ev view sessions           # list sessions of every machine
ev view dump --live 3f2a   # print a compact session summary as text
ev view dump --full --live 3f2a  # export complete visible transcript text
ev view dump --full session.jsonl  # the same export from a session log
```

The default dump is compact and truncates long messages. `--full` preserves
visible message and tool-result text, including newlines. It uses the same
transcript fold, not raw model replay: private reasoning and recalled memory
contents are excluded, and attachments are counted rather than exported.
Visible tool output can contain secrets; this export is not a redactor.
`ev view dump --help` explains the file and live forms.

`ev view` starts the local server when none runs, then opens ev-view
detached from the terminal. The local server lists the machines of your
tailnet, and each machine's server answers for its own sessions.

On macOS, `make macos-app` builds a local, ad-hoc signed `dist/ev.app`
that bundles ev and ev-view and opens from Finder; `make install` is
unchanged. [macOS readiness and distribution](docs/macos-readiness.md)
covers packaging, the icon, and what a public release still needs. There
is no published cask yet.

`ev view DIR` always creates a fresh conversation directly in that existing
local directory, using your shell's environment and the server's model and
permission defaults. It does not provision a Git workspace, even inside a
configured project. These sessions share the directory's files; use a project
workspace when you need file isolation. The command prints the session ID
before opening the viewer so you can recover if the window cannot open.

`ev view DIR --resume ID` accepts a full local session ID or unique prefix.
It checks that the session uses the supplied directory, including symlink
aliases, and never creates a session if resume fails. For a directory named
`open`, `settings`, or another viewer command, use `./open` or `ev view -- open`.

In the viewer, choose **New directory session** (Cmd-Shift-N), select the
executing machine, and enter an absolute directory path on that machine, or one
under `~`, which that machine's server resolves against its home. The path
field has the focus; Enter starts the session and Esc goes back with the draft
kept. This also works for a remote server. The selected server validates the directory and supplies its
own environment and defaults; automatic project placement is not used. Setup
errors stay on the page for retry with the same machine and path. Cluster
navigation remains available in both flows.

### Settings

Choose **Settings...** in the app menu (Cmd-, by default). Settings opens
in the main pane with **General**, **Providers**, **Defaults**, and
**Shortcuts** tabs. **Back** returns to your previous page without dropping
the session, message draft, or file-editing work. Unsaved changes prompt you
to save, discard, or keep editing before leaving.

**Providers** manages a machine's connections and credentials. **Defaults**
assigns them to Work, Background, Decisions, Realtime, and Dictation. Select
the executing machine in either tab. Remote defaults are editable; connections
and credentials require local access on that machine. Saved changes apply to
new work without a server restart; existing sessions retain their selections.
See [Providers and defaults](docs/providers.md) for setup and migration.

**General** keeps notification preferences; it no longer edits model or
background defaults.

**Shortcuts** customizes the actions below. Use **Search shortcuts** to
filter by action name, action ID, or current binding.

1. Choose **Record** beside an action.
2. Press one key combination to capture a candidate.
3. Choose **Save** to apply it, or **Cancel** to keep the current binding.

Recording alone does not change the binding. Escape can be recorded; use
**Cancel** to abandon a candidate. Leaving the tab or Settings cancels
recording. **Clear** immediately saves an unbound action; **Reset**
immediately restores and saves that action's default. Conflicting or
reserved bindings show an error instead of replacing the active shortcuts.

| Group | Configurable actions (default keys) |
|---|---|
| Application | Quit (Cmd-Q), Open Settings (Cmd-,), Next Session Needing You (Cmd-J), Toggle Changes (Cmd-Shift-C), Toggle Sidebar (Cmd-B), Toggle Inspector (Cmd-R), Start or End Voice (Cmd-Shift-V), New Session (Cmd-N), New Directory Session (Cmd-Shift-N), Close Tab (Cmd-W), Reopen Closed Tab (Cmd-Shift-T), Minimize (Cmd-M), Open Palette (Cmd-K), Open File (Cmd-P), Focus Message Box (Cmd-E) |
| Composer | Send Message (Enter), Queue Message (Cmd-Enter), Insert Newline (Shift-Enter), Interrupt Turn (Esc), Edit Message in Editor (Ctrl-G) |

Shortcuts accept one keystroke with optional modifiers, not multi-stroke
sequences. They apply only inside ev-view, not as OS-wide hotkeys. Composer
bindings apply to the session message box, not other text fields. Text
editing shortcuts, the file editor's Vim-style commands, conversation-tab
navigation (Cmd-Shift-] and Cmd-Shift-[, Cmd-1 to Cmd-9), Back (Cmd-[), and
hold-left-Option-Space dictation remain fixed. Application bindings require
Command or Control; printable Composer bindings also require Command or Control
to protect typing.

Saved shortcuts take effect without a server restart and live locally in
`$EV_STATE/view-shortcuts.json` (default
`~/.local/state/ev/view-shortcuts.json`), separate from server settings.
They apply to the viewer even when the session runs on another machine.
If loading or saving fails, correct the reported problem and use
**Retry / Reload**.

### Keys

These are the default viewer keys. Change the supported actions in
[Settings](#settings); other bindings remain fixed.

| Key | Action |
|---|---|
| Cmd-N | start a session where the open one works, or where the empty pane suggests (File menu) |
| Cmd-Shift-N | start a session in a directory you choose (File menu) |
| Cmd-W, Cmd-Shift-T | close the open tab; reopen the last closed one (File menu) |
| Cmd-1 to Cmd-8, Cmd-9 | select a tab; the last tab (Go menu) |
| Cmd-Shift-[, Cmd-Shift-] | previous and next tab, wrapping at either end (Go menu) |
| Cmd-M | minimize the window (Window menu) |
| Cmd-P | open a file of the open session's workspace by name or path (Go menu) |
| Cmd-K | open the palette: find a session by title, directory or id, a command, an action with its key, or a machine; Enter runs it, Esc closes (Go menu) |
| Cmd-[ | back: close Settings, a page, the timeline, Changes or the file pane (Go menu) |
| Cmd-E | put the cursor in the message box (Go menu) |
| Cmd-J | open the next session that waits on you (Go menu) |
| Cmd-Shift-C | show or hide Changes |
| Cmd-B | show or hide the sidebar (View menu) |
| Cmd-R | show or hide the inspector (View menu) |
| Cmd-Shift-] | select the tab to the right, wrapping to the first tab |
| Cmd-Shift-[ | select the tab to the left, wrapping to the last tab |
| Cmd-Shift-V | start or end voice on the open session (View menu) |
| Hold left Option-Space | dictate into the message box on macOS; release either key to finish |
| Enter | send, or run the highlighted command |
| Shift-Enter | new line |
| Cmd-Enter | queue for the next turn; in a comment, add it; in the message draft editor, save and close |
| Ctrl-G | edit the composer text in the built-in vim-like editor |
| Esc | close the top page or overlay, like Cmd-[; with none open, stop the running turn; in a command, a comment, or an edit, cancel |
| Tab | run the highlighted command, like Enter |
| j, k | next and previous file in Changes |
| Cmd-Q | quit |

## Development

```sh
make test        # go test -race ./...
make check       # go vet and golangci-lint
make view-test   # ev-view tests
make view-check  # rustfmt and clippy, with warnings as errors
make view-perf   # ev-view frame times and allocations against view/perf-baseline.json
make view        # build view/target/dist/ev-view, as installed
make view-run    # build and open ev-view from the checkout
```

`make view-perf` draws real views in a hidden window and fails when a
case's p95 is 30% slower than `view/perf-baseline.json` or over its
budget, or when a case allocates more than 1% more or retires more than
10% more instructions per sample. Run it
after each change under `view/`.

ev-view lives in `view/`, a Cargo workspace beside the Go module:

```
view/crates/
  ev-protocol/   event types, the fold, and the transcript model; no I/O
  ev-client/     a blocking HTTP/1.1 client with the standard library:
                 session lists, machine discovery, and the live follow
  ev-mermaid/    Mermaid diagrams, parsed and laid out into a plain scene
  ev-visuals/    shared headless SVG preparation and security limits
  ev-validate/   visual-fence validation library and backend helper binary
  ev-view/       the GPUI app: window, sidebar, transcript, timeline,
                 inspector, Markdown, and the debug commands
```

ev-view folds the event stream with the same rules as `internal/event`.
Following a session loads it into its server's memory, and loading a log
that a crash left open appends recovery events, so following a session
is not read-only. ev-view follows the selected session and relevant
subagent sessions: running or expanded calls, children
shown in the timeline, and all children when Changes is open. The sidebar
uses `GET /v1/sessions` rather than following every session, and skips
the body when its `ETag` says nothing changed. Each request
or stream runs on a thread of its own and reports to the window over a
channel, which applies a batch per redraw.

ev-view bundles IBM Plex Sans and IBM Plex Mono under the SIL Open Font
License 1.1 (`view/crates/ev-view/assets/fonts/OFL.txt`).
