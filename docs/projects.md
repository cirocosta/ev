# Projects

A configured project creates a fresh, independent Git workspace for each task.
Use it when concurrent sessions must not edit the same checkout. Isolation
separates files and Git state; tools still run with the server account's access.

## Configure a repository

In the viewer, open **Projects > Manage projects**, choose the executing machine,
and select **New project**. Supply an alias, repository, and base branch.
Git and repository access must be available on that machine.

You can also merge a project into its `$EV_HOME/settings.json`:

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

Replace the repository with one you can access. Aliases start with a letter or
digit and contain up to 64 ASCII letters, digits, dots, underscores, or dashes.
Each entry requires exactly `repository` and `base_branch`.

Repositories can use HTTPS, SSH, an absolute local path, or a `file:///` URL.
A local path refers to a Git repository on the executing machine. Do not embed
tokens or passwords in URLs. The base must name a branch, not a tag, commit,
or `refs/` path.

Editing or removing a definition does not retarget existing workspaces. Removal
only removes the catalog entry; sessions and repository files remain.

## Start work

```sh
ev projects
ev projects show app
ev --project app --permissions ask
ev --project app --base release/next --permissions ask
ev sessions --project app
```

Use an existing branch in place of `release/next`. `--project` is incompatible
with `--cwd`; `--base` requires `--project`. Creation needs an interactive
terminal and is not supported by `ev ask` or piped prompts.

For a remote project, configure it on that server and add `--remote NAME`:

```sh
ev projects show app --remote NAME
ev --remote NAME --project app --permissions ask
```

The same alias can refer to different repositories on different servers.
The executing server owns the catalog, Git credentials, provider defaults,
fetch, and workspace. Check the catalog before starting.

Creation prints the session ID, progress, workspace path, task branch, and
selected commit. The task branch is `ev/task/ID`. Each new attempt fetches the
selected branch; a failed fetch does not silently use a cached revision.
The session cannot execute until provisioning is ready.

## Resume or retry

Resume a ready session by ID with `ev resume SESSION_ID`. Do not add project
creation flags. Bare `ev resume` still selects by current directory, not alias.
Terminal `/new` starts another session in the same directory, not a fresh
workspace.

If creation fails or its response is lost, use the exact retry command ev prints:

```sh
ev --project-retry FULL_SESSION_ID
```

For a remote attempt, retain its original `--remote NAME`. Retry needs the
client's saved request in `$EV_STATE/project-requests/` and the full ID. Do not
combine it with new project, base, directory, provider, model, effort, or
permission selections. It preserves the original target and any already
selected commit. A ready retry verifies the workspace without resetting edits,
the index, commits, or a changed branch.

## Workspace contents

Workspaces live under `$EV_STATE/managed/workspaces/ID` on the executing server.
Each contains a complete private `.git`, with independent refs, index, config,
and objects. It does not depend on a linked worktree or shared Git hardlinks.
The acquisition cache under `managed/repositories/` speeds up new creation.

On macOS, object copies can use filesystem copy-on-write; otherwise ev copies
the data. Checked-out files, dependencies, and build output still consume space.
Plan disk capacity for concurrent workspaces.

Provisioning requires a SHA-1 repository and fetches the full ancestry of the
selected base branch. It does not mirror every branch. Shallow and partial
repositories are unsupported. External filters and hooks do not run during
provisioning: Git LFS files begin as pointers and submodule directories are
empty. Subsequent Git commands use the executing account's configuration.

Project instruction and skill discovery stops at the recorded workspace root.
Personal ev instructions and skills still apply.

## Close a workspace

Archiving preserves session history. Normal closure also attempts to remove the
owned workspace. Save needed files and commits first. To retain it:

```sh
ev close --keep-workspace SESSION_ID
```

To allow cleanup, use `ev close SESSION_ID`. If ev finds local work or an active
session depending on the workspace, it refuses removal. History can already be
archived when cleanup fails. Inspect the error before retrying.

`--discard-workspace` explicitly permits discarding local work. It is not a way
to bypass ownership checks. Keep and discard are mutually exclusive choices;
once cleanup completes, its recorded choice cannot be changed. A reviewed
archive cannot switch to keeping its workspace; keep is also refused once
removal has begun.

For ownership or missing-workspace errors, preserve the files and journal.
Inspect the printed workspace path with `git status` and `git log`. Do not edit
`.git/ev-owner.json` or journal events to force recovery; ev does not adopt an
arbitrary directory or overwrite an unknown destination.
