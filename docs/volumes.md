# Volumes

A volume is a directory that the ev server owns and names with a handle, a
string of 32 or 64 hexadecimal characters. A session that you start with
`--input`, `--pod`, or `--on` gets a volume of its own as its working
directory, filled from the inputs you name. A session that you start with
`--cwd`, or with no input at all, works in an existing directory and has no
volume.

Use a volume session when the agent must not touch your checkout, when the
server is on another machine and cannot see your files, or when the tools
run in a pod.

```sh
ev --input app=git:https://github.com/cirocosta/ev.git#main "run the tests"
```

Example output (the ID, handle, and path differ on your machine):

```text
ev: session 5f0c...; if this fails, rerun with --id 5f0c...
ev: volume 9a41... at /home/you/.local/state/ev/volumes/live/9a41.../data
```

The session's working directory is the volume, and the repository is in
its `app` subdirectory.

Because every input lands in a named subdirectory, a repository's own
`AGENTS.md` and its skill directories, such as `app/.ev/skills`, are one
level below the volume root and are not loaded automatically. The server
reads only the `AGENTS.md` and the skill directories at the root of the
volume, next to those of its configuration directory.
[Context](context.md) explains what a session reads and when.

## How inputs fill a volume

```mermaid
flowchart LR
    G["git: commit"] --> V["session volume"]
    O["volume: another volume"] --> V
    D["dir: server directory"] --> V
    V --> S["session working directory"]
```

Each `--input` has the form `NAME=SOURCE`. The server copies each source
into the subdirectory `NAME` of a new volume and publishes the volume only
when every copy is complete. Where the file system supports it, a copy
from another volume shares file data with its source (a reflink) until one
side writes.

| Source | What the server copies |
| --- | --- |
| `git:ENDPOINT#BRANCH[#COMMIT]` | A checkout of the branch tip, or of `COMMIT`, on a new branch `ev/task/SESSION_ID`. |
| `volume:HANDLE[/PATH]` | Another volume, or the directory `PATH` in it. |
| `dir:PATH` | A directory on the server's machine, without the files that Git ignores. |

Rules that apply to inputs:

- `NAME` is 1 to 64 ASCII letters, digits, `.`, `_`, or `-`, and starts
  with a letter or digit. Names are unique within a session.
- `COMMIT` is a full 40-character lowercase hexadecimal ID in the history
  of `BRANCH`. Without it, the server resolves the branch tip once, when
  the session is created.
- A `volume:` input needs a settled source: no open session owns the
  volume or works in it. Otherwise the request fails with `close session
  ID before using its volume`. For a closed pod session whose last copy
  from the pod failed, it fails with `close session ID again to copy its
  pod's workspace back first`.
- A `git:` input always names a branch. A `volume:` path, when given, is a
  directory in that volume.
- A relative `dir:` path is relative to the directory where you run `ev`,
  and works only with your local server.
- `--input` excludes `--cwd`.

**A `dir:` input, and a `git:` input whose endpoint is a local path or a
`file://` URL, read the server's own files. The server accepts them only
from a caller on its own machine.** A caller that reaches the server over
the network gets `directory and local repository inputs are only for the
server's own machine`. The server also refuses to copy `/`, a directory
that contains your home directory, or a directory that holds ev's own state
or configuration.

For each Git commit, the server keeps a cached volume that later sessions
copy from. `ev volumes` lists these caches next to the session volumes.

### Checkouts from other machines

A server that lacks a commit's cached volume can copy it from another of
your machines instead of fetching the commit from Git. List the machines
to ask under `volume_peers` in the server's `~/.ev/settings.json`. Each
name is a profile that `ev remote add` saved on that server:

```json
{
  "volume_peers": ["build-1", "build-2"]
}
```

```mermaid
flowchart LR
    S["new session, git: input"] --> L{"commit cached here?"}
    L -->|yes| V["session volume"]
    L -->|no| P{"a listed machine holds it?"}
    P -->|yes, copy it| V
    P -->|no| G["fetch from Git"] --> V
```

The server reads the branch tip from the repository with one small
request, then asks each listed machine, in order, for that commit's
volume. The volume's handle depends only on the repository, the branch,
and the commit, so every machine names the same checkout the same way.
The copy is stored as if this server had fetched it. With a pinned
`COMMIT` that a listed machine holds, the server does not contact the
repository at all.

Session creation reports `Copying the checkout from NAME` when a machine
has the volume, and `Fetching from Git` otherwise. A machine that does not
answer within 2 seconds, lacks the volume, or fails during the copy is
passed over; the server then fetches from Git as before.

**A listed machine is trusted for the content of the checkout. The server
does not compare the copy with the repository.** It accepts only a volume
that the machine labels as that commit's checkout, which a volume uploaded
by a client never is. List only machines that you own. Without
`volume_peers`, the server asks no machine.

The setting covers only the cached volumes of Git commits. A `volume:`
input must still be on the server; bring it with `ev volumes pull`.

### Retrying a failed start

The CLI prints the session ID before it sends the request. If creation
fails, run the same command again with `--id ID`. The server finds the
recorded request and finishes what is missing. It does not follow a newer
commit, and it does not reset a volume that is already filled. The same ID
with different inputs fails with `session id belongs to a different
request`.

### A pod session without inputs

With `--pod` or `--on` and no `--input`, the CLI uses the current directory
as one input named `checkout`. A local server copies the directory itself.
For a server on another machine, the CLI uploads the directory, without
the files that Git ignores, as a temporary volume and removes that volume
once the session has its own copy. See [Remote work](remote.md) for pods.

The CLI refuses to send `/` or a directory that contains your home
directory: `sending DIR would send your whole home directory; run from a
project directory or name inputs with --input`. A retry with `--id` reuses
the upload of the first attempt.

## Inspect and manage volumes

```sh
ev volumes                      # list
ev volumes show HANDLE          # one volume, its path, and its labels
ev volumes export HANDLE > work.tar
ev volumes pull MACHINE HANDLE  # copy a volume from another server
ev volumes remove HANDLE
```

Every form accepts `--remote NAME` to ask another server.

`ev volumes` prints one line for each volume, with tab-separated fields:
the handle, the creation time, the copy mode, and a description built from
the labels.

| Copy mode | Meaning |
| --- | --- |
| `reflink` | Files copied from other volumes share data with them. |
| `copy` | Files copied from other volumes were duplicated. |
| `none` | Files were written directly, as in a pulled volume. |

Labels record where a volume came from:

| Label | Set on |
| --- | --- |
| `session` | A session's volume; the value is the session ID. |
| `resource`, `repository`, `branch`, `commit` | The cached volume of a Git commit. |
| `origin` | `upload` for a directory that a client sent; the machine name for a pulled volume. |

### Export

`ev volumes export HANDLE` writes the volume as a tar stream to standard
output. It refuses to write to a terminal: `export writes a tar stream;
redirect it to a file`. The stream keeps modification times and ends with
the marker line `ev-archive-end` after the tar trailer, which is how an
importing server tells a complete stream from a cut one. A tar reader
stops at the trailer, before the marker. The volume must be settled, as
for a `volume:` input. If the export fails midway, the stream ends without
a trailer and the command fails with `export: ...`; discard the file.

### Transfer between servers

`ev volumes pull MACHINE HANDLE` makes the server you are talking to copy
a volume from another server. `MACHINE` is a saved remote or a machine
from `ev machines`. The copy keeps the handle and labels and adds the label
`origin=MACHINE`, then the command prints the handle. Pulling a handle
that already exists with the same labels returns the existing volume.

| Message | Cause |
| --- | --- |
| `machine "NAME" is not reachable` | The pulling server knows no remote or machine of that name. It reads its own `remotes.json` and machine list, not yours. |
| `the volume is already on this machine` | `MACHINE` names the pulling server itself. |
| `volume handle belongs to a different spec` | A volume with that handle and other labels exists here, for example one pulled earlier under another machine name. |
| `the volume archive has no end marker; upgrade the ev server it came from` | The other server runs an older ev. |

The pulling server uses its own credentials to reach `MACHINE`, so it
accepts the request only from a caller on its own machine. After you close
a session on another machine, `ev close` prints the exact `ev volumes pull`
command that brings its files to your local server.

To use a pulled volume, name it as an input of a new session:

```sh
ev --input app=volume:HANDLE/app "continue from here"
```

A server accepts only regular files, directories, and symbolic links in an
incoming archive. It keeps permission bits and drops ownership, setuid,
setgid, and sticky bits, and extended attributes. A pull fails if a
symbolic link points outside the volume. An upload from a client and a
workspace that comes back from a pod drop such links instead.

## Lifetime

A session's volume outlives the session's work but not the session.

| Action | Effect on the volume |
| --- | --- |
| `ev close ID` | Keeps it. The CLI prints the handle and where the files are. |
| `ev sessions delete ID` | Removes the closed session and its volume. |
| `ev volumes remove HANDLE` | Removes a volume that no session owns or works in. |

**`ev sessions delete` cannot be undone. Export or pull the volume first if
you need its files.** The command takes a full ID or a unique prefix, not
`last`, and asks for confirmation unless you pass `--yes`.

`ev volumes remove` refuses a session's volume while the session exists:
`session ID owns this volume, which goes when that session is deleted with
ev sessions delete or the viewer`. It also refuses a volume that an open
session works in, and answers `the volume is being copied or exported;
retry` while a reader holds it. Cached Git volumes and pulled volumes have
no owner on this server, so you can remove them at any time; the server
creates a Git cache again when a session needs it.

For a `dir:` input that is a Git checkout, `ev close` on the local server
also prints a `git fetch` command that takes the session's commits back
into the original directory.

## Where volumes live

The store is the `volumes` directory in the server's state directory,
which is `~/.local/state/ev` unless `EV_STATE` names another.

```text
volumes/
  init/HANDLE/    being created
  live/HANDLE/    published: volume.json and data/
  dead/HANDLE/    being removed
  locks/HANDLE    lock file
```

One rename from `init` to `live` publishes a volume, so a reader never sees
a partly filled one. When the server starts, it discards interrupted
entries under `init` and `dead`.

## Limits

| Limit | Value |
| --- | --- |
| Archive that a client uploads | 16 GiB |
| Time an upload may send nothing | 1 minute |
| Time one pull may take | 1 hour |
| Session preparations and volume transfers at once | 64 for each server |
| Workspace that a pod hands back | The pod's `disk` limit (64 GiB if that cannot be read) |

## Related

- [Sessions](sessions.md): starting, closing, and deleting sessions.
- [Remote work](remote.md): remote servers, machines, and pods.
- [HTTP API routes](http-api-routes.md): the `/v1/volumes` routes.
- [volume.rs](../crates/ev-store/src/volume.rs): the store.
- [volumes.rs](../crates/ev-session/src/volumes.rs): composing a session's
  volume.
- [volumes.rs](../crates/ev-server/src/volumes.rs): upload, export, and
  pull.
