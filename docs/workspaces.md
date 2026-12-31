# Choose a workspace

Use `--cwd DIR` to work in a directory you keep. Use `--input` for a
disposable copy. **Save changes outside that copy before `ev close`.**
Closing a session archives its conversation and can delete its files.

| New session | Where the tools run | What survives `ev close` |
| --- | --- | --- |
| `ev ask` from a local directory | Current directory | Directory and history |
| `ev ask --cwd DIR` | `DIR` on the server | Directory and history |
| `ev ask --input NAME=dir:PATH` | A new volume with a copy under `NAME/` | Original `PATH` and history |
| `ev ask --input NAME=git:ENDPOINT#BRANCH` | A new volume with a checkout under `NAME/` | Source repository and history |

A workspace sets the starting directory for tools. The server account
can still read and write other paths. Use a trusted directory and check
the files you include. A copy can contain private or untracked files.

## Try both kinds

Use the [local test server](quickstart.md), a configured model and
`jq`. Work in a new directory so the example can close both sessions.

```sh
lab=$(mktemp -d) || exit 1
mkdir "$lab/source"
printf 'blue\n' > "$lab/source/color"

ev ask --json --cwd "$lab/source" \
    'Read color. Reply with its contents. Do not edit.' > "$lab/here.json"
here=$(jq -er .session "$lab/here.json")
ev show --answer "$here"

ev ask --json --input "copy=dir:$lab/source" \
    'Read copy/color. Reply with its contents. Do not edit.' > "$lab/copy.json"
copy=$(jq -er .session "$lab/copy.json")
ev show --answer "$copy"
```

Both answers should say `blue`. Find the working directory on the local
server. Change a file in the copy. Check that the source still says
`blue`, then save the changed file outside the volume.

```sh
ev volumes
work=$(ev sessions --json "$copy" | jq -er '.[0].cwd')
printf 'red\n' > "$work/copy/color"
cat "$lab/source/color"
cp "$work/copy/color" "$lab/saved"
cmp "$work/copy/color" "$lab/saved"
```

## Close a session

Use the full session ID. `ev close last` acts immediately on the latest
open session in the directory. Another client can change that selection.

Wait for writers to stop. Save any work you need, including untracked
files and local Git commits. Push commits you want to keep to a remote
you control, or copy them out. A commit in the volume alone is lost
when ev removes the checkout.

```sh
ev close "$here"
ev close "$copy"
cat "$lab/source/color" "$lab/saved"
test ! -e "$work"
ev show --answer "$copy"
```

The files print `blue` and `red`. The recorded answer still says `blue`.

* `ev close` takes control, stops the session and archives it. To stop
  just the current turn, run `ev interrupt ID`. To leave work running,
  detach the client.
* An ordinary fork can share the same directory. If another session
  still uses the volume, cleanup can fail after the owner closes.
  Save the work, finish the dependent session, then repeat `ev close`
  on the original ID. Use the ID in the error to find the dependent.
* A completed older archive can retain a workspace. Repeating `ev close`
  preserves that decision. If the server reports `archive reclamation
  is disabled`, read the history and leave the journal intact.
* If ev stopped after publishing the workspace but before recording
  ownership, closing the session keeps the files. If ev offers to delete
  the session, save any files and history you need first. Deletion checks
  that the volume belongs to the session and no other session needs it.

## Delete history

`ev sessions delete ID` permanently deletes a closed session, its
attachments and any remaining owned volume. It can fail if another
session depends on it. The command asks for confirmation in a terminal.
For unattended use it requires `--yes`. Use full IDs.

To delete **only the two example conversations**, check their IDs first.

```sh
ev sessions --json "$here"
ev sessions --json "$copy"
ev sessions delete --yes "$here"
ev sessions delete --yes "$copy"
```

## Combine inputs

Repeat `--input` with distinct names. Each name is a subdirectory of
the volume. New sessions reject `.` as a name. Quote each specification,
especially Git URLs and paths with spaces.

```text
ev ask --input "code=git:$url#main#$commit" \
       --input "spec=dir:$lab/source" \
       'Compare code/ with spec/. List differences without editing.'
```

| Source | Selection |
| --- | --- |
| `dir:PATH` | Copy a directory on the server. A local relative path starts in the CLI directory. A remote directory needs an absolute path and access over the server's own socket. |
| `git:ENDPOINT#BRANCH[#COMMIT]` | Resolve a branch or pin a full 40-digit lowercase hexadecimal commit. |
| `volume:HANDLE[/PATH]` | Copy all or part of an available volume. An open owner blocks reuse. |
| `github-pr:URL` | Capture a pull request's discussion and check out its head. |
| `github-issue:URL`, `jira:URL` | Capture an issue or ticket through the configured server integration. |

## Inspect or transfer a volume

`ev volumes` lists handles, creation times, copy modes and labels.
`ev volumes show HANDLE` prints the path on the server. The handle
differs from the session ID.

```text
ev volumes show HANDLE
ev volumes export HANDLE > work.tar
tar -tf work.tar
ev volumes pull MACHINE HANDLE
```

Export and pull need an available volume, for example a retained
source volume. **Do not close a session to make its workspace
exportable.** Export refuses an open owner and close can discard the
only copy. Check the export exit status before using the file. Shell
redirection creates a file even if the command fails.

Pull copies from `MACHINE` to the selected server and prints the new
handle. `ev volumes remove HANDLE` removes an unused volume. Check its
labels and path first.

[Documentation](README.md) | [Server routes](http-api-routes.md#volumes-and-workspaces)
