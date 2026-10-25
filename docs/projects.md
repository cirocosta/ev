# Projects

A project organizes related sessions. Create one with a name and optional
description; it does not need a repository. Linking a project does not select
inputs or change repository-scoped memory. In the viewer, open **Projects** and
choose **New project**. See [the session composer](viewer.md#start-with-a-prompt)
for inline project mentions and optional inputs.

Repositories are separate Git resources. The viewer's **Repositories** page
manages them; the existing `ev projects` and `ev --project` commands below keep
their Git-workspace behavior for compatibility. Use [volumes](volumes.md) to
compose working copies of resources, folders, and previous volume outputs.

For work directly in an existing checkout, use `ev --cwd /absolute/path`.
Tools run with the executing server account's access; copies are not OS sandboxes.

The native macOS form, with sample data in an isolated preview:

![Create a project with a name and optional description](images/ev-view-project-create.png)

## Organizational catalog

Organizational projects group work independently of Git repositories. They have
an immutable 32-lowercase-hex `id`, a `name`, and an optional `description`.
Selecting one does not select a repository or change repository-scoped memory.
The Git resource definitions and CLI workflows below remain compatible.

Servers advertising `project-catalog` expose `GET /v1/project-catalog` and
`GET /v1/project-catalog/{id}`. Create or edit with
`PUT /v1/project-catalog/{id}` and `{"definition":{...},"previous":null}` for a
new entry, or the exact previous entry for an edit. Delete with
`DELETE /v1/project-catalog/{id}` and `{"previous":{...}}`. Stale edits return
409. Catalog removal never removes sessions or execution files.
`ev-client` exposes `WorkProject`, `work_projects`, `put_work_project`, and
`remove_work_project` separately from the Git resource API.

General session requests (`POST /v1/sessions` with `general:true`) and volume
session requests accept optional `project_id`. It must exist at first admission;
retain it with the session ID across retries. The journal header records it,
session summaries expose it, and forks inherit it. Retries of accepted sessions
still work after catalog deletion. Omission preserves historical request hashes.

The catalog persists under `$EV_STATE/project-catalog/`. On first access, existing
legacy Git aliases are imported once without rewriting settings or historical
journals. Each alias retains its name; its stable identity includes the alias and
normalized repository, so equal aliases on unrelated repositories do not collide.
Several aliases for one repository remain separate entries; the first in lexical
order permanently supplies historical sessions' effective association. Later Git
resources do not create organizational projects, and Git definition changes do
not retarget that mapping. Explicit session association wins. Deleted entries are
not resurrected by legacy import.

## Configure a Git resource

Configure the resource on the machine that will execute the session. That machine
needs Git and access to the repository, including any SSH keys or Git credentials.

In the viewer, open **Projects**, choose **Manage projects**, then
**Repositories** and **New repository**. Enter an alias, repository, and base
branch.

Alternatively, merge this entry into that server's `$EV_HOME/settings.json`:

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

Replace the example repository with one you can access. See
[configuration](configuration.md) for the settings path and file permissions.
An alias starts with a letter or digit and contains at most 64 ASCII letters,
digits, dots, underscores, or dashes. Each definition has exactly `repository`
and `base_branch`.

Repositories accept HTTPS, SSH, an absolute local path, or a `file:///` URL.
Local paths refer to repositories on the executing machine. Keep passwords and
tokens out of URLs. The base must name a branch, not a tag, commit, or `refs/` path.

Changing a definition affects new requests. It does not retarget an existing
workspace. Removing the definition leaves sessions and repository files intact.

## Start an isolated task

Inspect the target before starting:

```sh
ev projects
ev projects show app
ev --project app --permissions ask
```

To select a different existing base branch:

```sh
ev --project app --base release/next --permissions ask
```

Project creation requires an interactive terminal. It does not work with
`ev ask` or piped prompts. `--project` conflicts with `--cwd`, and `--base`
requires `--project`.

For another server, add `--remote NAME` to the inspection and creation commands.
The same alias can identify different repositories on different servers.
That server supplies the Git credentials, provider defaults, and workspace.
See [remote machines](remote.md).

Creation reports the session ID and provisioning progress. The workspace uses
branch `ev/task/ID`. A new request fetches its selected base branch; a failed
fetch does not silently fall back to an old cached revision. The session cannot
execute until provisioning is ready.

List project sessions with:

```sh
ev sessions --project app
```

## Resume or retry

Resume a ready session with `ev resume SESSION_ID`, adding its original remote
selection if needed. Do not add project-creation flags. Bare `ev resume` selects
by the current directory, not a project alias. Terminal `/new` creates a session
in the same directory; it does not provision another workspace.

If creation fails or its response is lost, use the full ID from the printed retry
command:

```sh
ev --project-retry FULL_SESSION_ID
```

Keep the original `--remote NAME` for a remote request. The client saves its
request under `$EV_STATE/project-requests/`. Retry needs that saved request and
cannot override the project, base, directory, provider, model, effort, or
permissions. It preserves the original target and any selected commit.

Retrying an already ready workspace verifies it without resetting local edits,
the index, commits, or a changed branch. A lost response does not prove creation
failed; inspect the session before starting a separate request.

## Know what the workspace contains

Workspaces live at `$EV_STATE/managed/workspaces/ID` on the executing server.
Each has a private `.git`, including its refs, index, configuration, and objects.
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

Closing archives the session history and normally attempts workspace removal.
Save needed files and commits first. To archive while retaining the checkout:

```sh
ev close --keep-workspace SESSION_ID
```

Use `ev close SESSION_ID` to request normal cleanup. ev refuses removal when it
finds local work or an active session depending on the workspace. The history may
already be archived when cleanup fails. Inspect the error and workspace before
retrying.

`--discard-workspace` allows cleanup to discard local work. It still requires
valid ownership and bindings. Keep and discard are mutually exclusive. A
completed archive choice cannot change; keeping is also refused after removal
has started or when the archive has been reviewed.

For ownership errors, preserve the files and journal. Inspect the workspace with
`git status` and `git log`. Do not edit `.git/ev-owner.json` or journal records to
force recovery. See [troubleshooting](troubleshooting.md).
