# Projects

A project organizes related sessions. Create one with a name and optional
description; it does not need a repository. Linking a project does not select
inputs or change repository-scoped memory. In the viewer, open **Projects** and
choose **New project**. See [the session composer](viewer.md#start-with-a-prompt)
for inline project mentions and optional inputs.

Git repositories are optional creation-time [volume inputs](volumes.md),
independent of organizational projects. Specify an endpoint and branch directly
to copy a checkout, folder, or previous settled output into a new session.

For work directly in an existing checkout, use `ev --cwd /absolute/path`.
Tools run with the executing server account's access; copies are not OS sandboxes.

The native macOS form, with sample data in an isolated preview:

![Create a project with a name and optional description](images/ev-view-project-create.png)

## Organizational catalog

Organizational projects group work independently of Git repositories. They have
an immutable 32-lowercase-hex `id`, a `name`, and an optional `description`.
Selecting one does not select a repository or change repository-scoped memory.

Servers advertising `project-catalog` expose `GET /v1/project-catalog` and
`GET /v1/project-catalog/{id}`. Create or edit with
`PUT /v1/project-catalog/{id}` and `{"definition":{...},"previous":null}` for a
new entry, or the exact previous entry for an edit. Delete with
`DELETE /v1/project-catalog/{id}` and `{"previous":{...}}`. Stale edits return
409. Catalog removal never removes sessions or execution files.
`ev-client` exposes `WorkProject`, `work_projects`, `put_work_project`, and
`remove_work_project`. Git inputs use the separate volume creation API.

Directory or general session requests (`POST /v1/sessions`) and volume session
requests (`POST /v1/volume-sessions`) accept optional `project_id`. It must exist at first admission; retain it with
the session ID across retries. The journal header records it, session summaries
expose the effective association, and forks inherit it at the chosen message boundary. Retries of accepted sessions still work after
catalog deletion. A retry that names a different project, or omits it, is refused:
a volume session's request identity hashes its ID, inputs, pod request, and
`project_id` together. A session without `project_id` is ungrouped; the server
does not infer a project from its repository.

The catalog persists in `$EV_STATE/project-catalog/catalog.json`.

## Move and archive a project

Drag an open root normal conversation onto an organizational project on its
executing machine to change grouping only. Or right-click the conversation,
choose **Move to project...**, and select an active project from that machine.
Use **Back** to return to the session menu or **Dismiss** to close the picker. This does not change cwd, files,
workspace ownership, instructions, memory identity, or provider resources.
Children stay under their owner.

**Archive**, below Projects, accepts conversation drops to
open the existing review. A project drop first fetches fresh listings from every
known machine and shows a frozen scope. Unavailable listings block capture.
Confirm that scope, then review each independent conversation separately; normal
delegated descendants are cleaned up leaves first, but forks receive their own
review. Dirty discard is confirmed for one named workspace at a time. Cancel between conversation reviews; an in-flight conversation cleanup must
finish first. Already completed archives are not rolled back.

The catalog is retired only after all frozen conversations complete. Empty
projects require explicit catalog-only confirmation. This is not a global
transaction: unknown machines and conversations created or reassociated after
capture are outside the scope, and a catalog conflict can leave partial catalog
retirement. Reload and confirm a new scope rather than overwriting concurrent
edits. Catalog records retain `id`, name, and description with
`archived:true`. **Manage projects** lists archived records and offers
**Restore project**; restoring never restores deleted workspaces or reopens chats.

### Association protocol

Project association requires session controller admission and an active local
catalog target. Children and closed sessions refuse. Summaries
include `project_revision` (zero before the first move). Only association events
advance this revision; unrelated streaming does not conflict. Retain the exact
request across a lost response. Changed content under the same identity and stale
revisions refuse. An exact retry acknowledges the original `request` and
`revision`, alongside `current_revision` and `current_project_id`; use the current
values, never an old acknowledgement, to update presentation. The creation header
is unchanged. Older servers without this endpoint return not found; clients must
not substitute a local grouping override. Catalog archive/restore uses the existing
full-record PUT CAS with `archived` (legacy omitted fields decode false).

## Choose a Git input

The executing server needs Git and access to the repository, including any SSH
keys or Git credentials. In the Home composer, type `@`, choose **Copy Git
repository**, and enter an endpoint, branch, and optional full lowercase
hexadecimal commit. This creates one copied input when you send the prompt; it
never saves a repository alias or attaches a live checkout.

Endpoints accept credential-free HTTPS, SSH, an absolute local path, or a
`file:///` URL. Local paths refer to the executing machine. The branch must name
a branch, not a tag, commit, or `refs/` path. The server validates access and
resolves the commit before recording the session.

## Start an isolated task

Copy an explicit Git input into a session-owned volume:

```sh
ev --input .=git:https://example.com/app.git#main --permissions ask
```

The executing server supplies Git credentials and provider defaults. Add
`--remote NAME` to select another server. The endpoint and branch are part of
the request identity; no saved repository alias is involved. The server pins the
resolved commit before the session can execute. See [volumes](volumes.md) for
multiple inputs, optional commit pins, retry safety, and lifetime rules.

Resume with `ev resume SESSION_ID`, adding the original remote selection when
needed. Bare `ev resume` selects by the current directory. Terminal `/new`
creates a session in the same directory; it does not copy another workspace.

## Know what the workspace contains

Git inputs live in the session volume at
`$EV_STATE/volumes/live/HANDLE/data` on the executing server. Each copied checkout
has a private `.git`, including its refs, index, configuration, and objects.
It does not depend on a linked worktree or shared object hardlinks. A separate
acquisition cache under `managed/repositories/` supports later requests.
Account for the disk space used by each checkout and its build output.

Provisioning requires SHA-1 Git repositories and full ancestry of the selected
branch. Shallow and partial repositories and trees containing submodules are
unsupported. Provisioning does not run external filters or hooks: Git LFS files
start as pointers. Later Git commands use the executing account's settings.

Repository instruction and skill discovery stops at the recorded workspace root.
Personal ev instructions and skills still apply; see [tools](tools.md).

## Close and clean up

Closing archives the session history and retains a volume session's output.
Deleting the session removes its owned volume after dependency checks. Existing
unmanaged working directories are never owned or removed by closing a session.
See [volumes](volumes.md#outputs-and-lifetime) for copies, forks, and deletion.

Ordinary workspace cleanup still verifies ownership and refuses unsafe removal
or active dependents. Preserve files and journals after an ownership error;
do not edit ownership records to force cleanup. See
[troubleshooting](troubleshooting.md).

Project archive captures reachable machines and owned descendants before review.
An unavailable machine or unresolved parent-machine identity blocks capture rather
than silently omitting descendants. Each tree completes from leaves to owner;
a durable archive flag alone does not confirm that resource teardown succeeded.
Previously completed archives use `POST /sessions/{id}/archive-cleanup` with `{}`
(`Client::confirm_archive_cleanup`) instead of claiming or archiving again. This
waits for resource cleanup without changing the recorded review, workspace
retention, or controller. It rejects open or incomplete archives. Ordinary loading
and recovery still apply; the confirmation itself appends no archive decision.
