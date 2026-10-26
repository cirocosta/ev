# Volumes

A volume is a directory with a handle, owned by the executing server. A
volume session runs like a container: you name its inputs when you start it,
the server builds the session's own volume from them, and the volume stays
after the session closes as its output. Many sessions can start from the same
commit. Each one gets an independent, writable copy that shares file data with
the others where the filesystem supports it.

Git inputs name an endpoint and branch directly, without saved aliases. A
commit is a **version**, and the directories a session starts from are its
**inputs**. The store follows Concourse's baggageclaim.

Tools still run with the server account's access. A volume is a directory, not
an OS sandbox.

## Start a session from inputs

Name one or more creation-time inputs. Git endpoints are fetched by the
executing server; no repository catalog is required:

```sh
ev --input api=git:https://example.com/app.git#main
ev --input api=git:https://example.com/app.git#main --input web=git:https://example.com/site.git#main --permissions ask
ev ask --input api=git:https://example.com/app.git#main "Summarize the open TODOs in api/"
```

`--input NAME=SOURCE` copies the source to `NAME/` below the session's
directory. The session's working directory is the volume root, so files you or
the agent create there sit next to the inputs. Use `.` as the name of a sole
input to make the root itself the checkout:

```sh
ev --input .=git:https://example.com/app.git#main
```

The input sources are:

| Source | Meaning |
| --- | --- |
| `git:ENDPOINT#BRANCH` | The branch tip of an explicit Git endpoint, resolved at creation. |
| `git:ENDPOINT#BRANCH#COMMIT` | A full 40-character commit in the history of that branch. |
| `volume:HANDLE` | A copy of another volume. |
| `volume:HANDLE/PATH` | A copy of one directory of another volume. |
| `dir:PATH` | A copy of a directory on the server, without what Git ignores; local callers only. |

Quote Git specifications when your shell requires it. The `#` separators
leave SSH endpoints such as `git@host:owner/repo.git` intact. Endpoints and
branches containing `#` must use the separate HTTP fields instead.

Each Git input has its own `.git`, on branch `ev/task/SESSION_ID` at the
selected commit, with `origin` set to the repository. Commits, branches, and
the index of one session never affect another session.

To run the session's tools in a Kubernetes pod, add `--pod CONTEXT`; see
[pods](pods.md). `--input` excludes `--cwd` and `--project`. Session flags such as `--provider`,
`--model`, and `--permissions` work as usual.

## How creation works

1. The server fetches each Git input's branch into its acquisition cache and
   resolves the commit.
2. For each commit it ensures one **version volume**: a checked-out copy of
   that commit. The server makes it once and shares it between all sessions
   that use the commit. Nothing writes to it.
3. The server records the session with the resolved inputs. The journal now
   holds the exact commits, like a container spec pinned to image digests.
4. The server stages the session volume, copies each input into it, and
   publishes it with one rename. The session runs only after the volume is
   ready.

Creation prints the session ID before it sends the request. If the command
fails or loses its connection, run the same command again with `--id`:

```sh
ev --id 0123456789abcdef0123456789abcdef --input api=git:https://example.com/app.git#main
```

A retry with the same ID and inputs resumes the recorded session. It keeps the
recorded commits even if the branch moved, and it never resets a ready
volume. Settings flags on a retry are ignored: the session keeps the settings
it was recorded with. The same ID with different inputs is refused.

Creation also prints the session's volume handle and directory.

A failed Git fetch or an invalid input records nothing. The server can
keep version volumes that it pulled before the failure; they are caches.

## Copy-on-write

The server copies files with `FICLONE` where the filesystem supports reflinks,
such as XFS and btrfs. A clone shares data extents with its source until one of
them writes. On other filesystems, such as ext4, the server copies every
byte. `ev volumes` shows which method each volume used (`reflink` or `copy`).

A copy never depends on its source. You can remove a version volume while
sessions that copied it continue to work.

These are measurements from one run in an incus VM (Linux 7.0, 4 vCPUs). Each
session started from the same commit of this repository, through `ev ask`:

| Filesystem | First session | Later sessions | Disk for 5 more sessions | Method |
| --- | --- | --- | --- | --- |
| ext4 | 2190 ms | 226-413 ms | 216 MiB | copy |
| XFS | 2026 ms | 115-170 ms | 3 MiB | reflink |
| btrfs | 2317 ms | 124-242 ms | 6 MiB | reflink |

The first session includes the fetch and the version volume. A copied
checkout has a new inode for each file, so the first `git status` in a session
reads the files again to refresh the index.

Put `EV_STATE` on XFS or btrfs to get reflinks. See
[configuration](configuration.md) for the state directory.

## Outputs and lifetime

Closing a session keeps its volume. Use a closed session's volume, or one of
its directories, as an input of a new session:

```sh
ev volumes
ev --input previous=volume:HANDLE/report --input api=git:https://example.com/app.git#main
```

The server refuses to copy or export a volume while any open session works in
it, because the copy could capture files mid-write. Close the session, and any
fork of it, first. A fork cannot start while the volume is being copied or
exported.

A session's volume lives as long as the session. Deleting the session removes
its volume; the server removes the data after the session is gone, so a large
volume does not hold up other sessions. A fork shares the source session's
volume, as a fork shares the directory of any other session, so the server
refuses to delete a session while a fork of it exists.

## Manage volumes

```sh
ev volumes                     # handle, created, copy mode, contents
ev volumes show HANDLE         # path and labels
ev volumes remove HANDLE       # a volume no session owns or works in
ev volumes export HANDLE > volume.tar
ev volumes pull MACHINE HANDLE
```

Add `--remote NAME` to act on another server. Volume data lives at
`$EV_STATE/volumes/live/HANDLE/data` on the executing server.

## Move volumes between machines

`ev volumes pull MACHINE HANDLE` asks the local server to copy a volume from
another machine of the same owner. The server connects to the source server
through the same machine resolution that remote subagents use, and streams the
tar archive straight into its own store, reporting progress until it is done.
The client does not carry the data. Disconnecting stops the copy.

The copy keeps the source's handle and labels and adds `origin`, the machine
it came from. Pulling a handle that is already here returns the local volume,
so repeating a pull whose answer was lost is safe, and a version volume pulled
from another machine serves local sessions of that commit without a fetch.
Pulls reach other machines with the server's own credentials, so the server
accepts them only from the local socket. Archives end with a marker that tells a complete
stream from a cut one; a server too old to write it cannot be pulled from. See [remote machines](remote.md).

A pulled archive may contain only regular files, directories, and symbolic
links that resolve inside the volume, even through other links. The server
drops ownership, setuid and setgid bits, and extended attributes, and fails
the pull if the stream breaks, even after a complete-looking archive. A pulled
`.git` keeps its configuration; treat a pulled volume like any directory you
give to ev.

## HTTP API

All paths start with `/v1`.

| Method and path | Request or result |
| --- | --- |
| `POST /volume-sessions` | `{"id":"...","inputs":[{"name":"api","repository":"https://example.com/app.git","branch":"main"}],"settings":{...}}`; NDJSON progress, then the session. |
| `GET /volumes` | `{"volumes":[...]}` |
| `GET /volumes/{handle}` | One volume, with its `path` and `labels`. |
| `DELETE /volumes/{handle}` | Removes a volume that no session owns. |
| `GET /volumes/{handle}/stream` | The volume as a tar stream. |
| `PUT /volumes/{handle}` | A tar stream such as the one above becomes volume `handle`, labeled `origin=upload`; putting a live handle again returns it. Links out of the tree are dropped, and an upload idle for a minute fails. |
| `POST /volumes/pull` | `{"machine":"NAME","volume":"HANDLE"}`; local socket only. NDJSON progress, then the volume. |

A pod request adds `"pod":{"context":"NAME","image":"IMAGE"}`; see
[pods](pods.md). Instead of `context`, `"on":{"KEY":"VALUE"}` asks the
server to choose a pool by its labels, the first match in the byte order of
pool names, so uppercase names sort first. See
[pod clusters](pod-clusters.md#choose-a-pool-by-labels). An input object has `name` and either `repository` (the Git endpoint)
with a required `branch` and optional full `commit`, `volume` with an optional
`path`, or `directory`, an absolute path on the server. These sources are
mutually exclusive. The server records each Git input with its resolved commit
before composing the session volume. There is no alias lookup or live attachment.
Optional `project_id` associates the session
with an organizational [project](projects.md), independently of its inputs.
A volume object has `handle`, `copy_mode`
(`reflink` or `copy` for copied inputs, `none` for files written directly), `labels`, `created`, and `path`. The session
summary carries `volume`: the session's own `handle` and its resolved
`inputs`, and `pod` for a pod session. Refusals because a volume is in use return `409 / conflict`.

## Store layout

```text
$EV_STATE/volumes/
  init/HANDLE/{volume.json,data/}   being created
  live/HANDLE/{volume.json,data/}   published
  dead/HANDLE/{volume.json,data/}   being removed
  locks/HANDLE                      serializes creation, copies and removal
```

A volume is created in `init` and published by one rename to `live`.
Removal renames it to `dead` before deleting the data. When the server
starts, it discards entries in `init` and `dead` whose lock is free, so a crash
never leaves a partial volume under `live`. Copies and exports take a shared
lock on their source; removing a volume while one runs fails with a conflict
after a short wait instead of blocking.

`volume.json` records the handle, the copy mode, labels, and the creation
time. A volume starts empty or from a tar stream; copies of other volumes fill
it before it is published. Session volumes have the label `session`. Version
volumes have `resource`, `repository`, `branch`, and `commit`, and a handle
derived from the endpoint, branch, commit, and checkout policy.

## Limits

- Inputs are fixed when the session starts. You cannot attach or detach an
  input of a running session.
- Repository instructions are discovered at the volume root only. An
  `AGENTS.md` inside `api/` is not loaded automatically; it is loaded when the
  sole input is mounted at `.`.
- The viewer shows a volume session's inputs and setup progress or failure.
- `--project` sessions keep their own workspace model. See
  [projects](projects.md).
- Pulls have no size limit.
