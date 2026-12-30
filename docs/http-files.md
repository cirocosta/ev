# Edit a file and attach an image

These examples use the [local test server](quickstart.md). Start at
the ev checkout root. Use one shell with Git, OpenSSL, jq and curl
with `--fail-with-body`. Only [the last turn](#send-the-image)
needs a model.

## Start an editor

Check the [server API](http-api.md#check-the-server). Create a session
in a temporary directory. Leave the Git history empty so there is no
committed version of `note.txt`.

```sh
set -eu
work=$(mktemp -d /tmp/ev-edit.XXXXXX)
git init -q "$work"
printf 'Draft\n' >"$work/note.txt"
socket=$EV_STATE/ev.sock
base=http://localhost/v1
client="editor-$(openssl rand -hex 16)"
sid=$(openssl rand -hex 16)
api() {
    curl -sS --fail-with-body --unix-socket "$socket" \
        -H "X-Ev-Client: $client" "$@"
}
create=$(jq -nc --arg id "$sid" --arg cwd "$work" '{id:$id, cwd:$cwd}')
entry=$(api -H 'Content-Type: application/json' \
    --data "$create" "$base/sessions")
life=$(printf '%s\n' "$entry" | jq -er --arg id "$sid" '
    select(.id == $id) | .incarnation | strings | select(length > 0)')
url=$base/sessions/$sid
printf 'session=%s work=%s\n' "$sid" "$work"
```

Use one client ID throughout. For a new session keep both the session
ID and its `incarnation`. A later session can reuse the same ID.

## Read the working file

The example uses a relative path. For names with spaces or special
characters, pass `-G --data-urlencode "path=$name"` to curl.

The editor can read and save files **outside the working directory**.
It accepts absolute paths and follows links. A save through a link
replaces its target. Keep paths chosen by the user separate from
paths in untrusted documents. Use the
[document image route](http-api-routes.md#files-and-attachments)
for pictures in Markdown.

```sh
read_note() { api "$url/file?path=note.txt&git_head=defer"; }
note=$(read_note)
v=$(printf '%s\n' "$note" | jq -er .version)
h=$(printf '%s\n' "$note" | jq -er .head_version)
printf '%s\n' "$note" | jq .
api "$url/file/head?path=note.txt&version=$h" | jq .
api "$url/file?path=note.txt&git_head=defer&known_version=$v" | jq .
```

The first read returns `content` and two opaque tokens.

* Keep `version` with the draft. It identifies the working file,
  including its metadata. Use it for saves and change checks.
* Pass `head_version` to `/file/head` as `version`. It also identifies
  the resolved path. The server reads the Git commit at the time
  of the second request. Apply the reply only to the original load.

In this example `/file/head` returns `{"git_head":""}` because the
file is new. The last read returns HTTP 200 with JSON `null` because
the working version still matches. The server checks `known_version`
only with `git_head=defer`. Omit both to read the file and its Git
baseline together.

## Save once

Send just the path, new text and working version. Use the version
from the save reply for the next edit. Keep the newline in the JSON
string. Shell command substitution strips trailing newlines from
plain text.

```sh
save_note() {
    api -X PUT -H 'Content-Type: application/json' --data "$1" "$url/file"
}
edit=$(jq -nc --arg v "$v" '{path:"note.txt", content:"Ready\n", version:$v}')
saved=$(save_note "$edit")
printf '%s\n' "$saved" | jq '{content, version}'
v=$(printf '%s\n' "$saved" | jq -er .version)
api "$url/file/head?path=note.txt&version=$h" | jq .
```

Now `/file/head` returns `{"git_head":null}`. The old token no longer
matches. A null baseline can also mean the file has no Git work tree,
Git timed out or the committed file is binary or too large.

## Reproduce a conflict

Prepare a second save. Use [ev Lisp](lisp.md) to edit the file before
sending it. The PUT should fail with HTTP 409. Expect curl to print
an error.

```sh
edit=$(jq -nc --arg v "$v" '{path:"note.txt", content:"Sent\n", version:$v}')
ev lisp run --cwd "$work" -f - <<'LISP'
(call "edit_file"
      {"path":"note.txt" "old_string":"Ready" "new_string":"Review"})
LISP
if reply=$(save_note "$edit"); then
    printf 'Unexpected save: %s\n' "$reply" >&2
    exit 1
fi
printf '%s\n' "$reply" | jq -e 'select(.code == "conflict")'
api "$url/file?path=note.txt&git_head=defer&known_version=$v" |
    jq '{content, version}'
```

The last read shows `Review`. Keep the unsaved `Sent` draft. Compare
it with the latest text before making another save.

| Result | What to do |
| --- | --- |
| 400 | Check the fields and the file on disk. Use a regular file without special mode bits. Both versions must be UTF-8 without NUL and at most 2.5 MiB. Session journals are read-only. |
| 404 | Check the path. This operation replaces an existing file. |
| 409 | Check the error code and message. The file changed, another save is in progress or a client holds control. |
| 410 | The session closed. Keep the draft. |
| 500 `saved_uncertain` | The replacement happened. Reload before doing anything else. |
| 503 | Check workspace readiness, file permissions and storage. |
| Connection lost | Read the working file again. The write might have succeeded. |

See [file reads](../crates/ev-server/src/files.rs) and
[editor saves](../crates/ev-session/src/files.rs). A file save checks
the version and control. It does not take an incarnation guard.

## Upload an image

Send the image bytes to the original incarnation. The upload stores
the image without starting a turn. Download it and compare the bytes.

```sh
image=crates/ev-mermaid/tests/examples/gantt-project.png
blob=$(api -H 'Content-Type: application/octet-stream' \
    --data-binary "@$image" "$url/incarnations/$life/blobs")
printf '%s\n' "$blob" | jq .
ref=$(printf '%s\n' "$blob" | jq -er .ref)
api "$url/blobs/$ref" -o "$work/copy.png"
cmp "$image" "$work/copy.png"
```

The reply describes a 1,060 by 292 PNG. `ref` identifies the bytes by
their SHA-256 digest. Uploading the same image again to that session
reuses the stored copy.

* Use PNG, JPEG or GIF. The file viewer can also read WebP.
* Each dimension must be between 1 and 8,192 pixels.
* Allow 16 MiB per image, 128 MiB per session and eight images per input.

The server waits 30 seconds for the image body plus one second per
full 64 KiB in a declared length up to 16 MiB. An unknown or oversized
length gets 30 seconds. In the terminal, Alt-V cancels a pending paste
and frees the request queue. The server may already have saved the image.

## Send the image

Use a model that can read images. This step sends the example chart
to the provider and can incur charges. Keep the input ID if the
connection fails.

```sh
input=$(openssl rand -hex 16)
request=$(jq -nc --arg id "$input" --arg life "$life" --arg ref "$ref" '{
    type:"input.submit", id:$id, mode:"queue", expected_incarnation:$life,
    text:"Name the type of chart in this image. Use no tools.",
    attachments:[{ref:$ref, name:"chart.png"}]
}')
printf 'input=%s\n' "$input"
receipt=$(api -H 'Content-Type: application/json' \
    --data "$request" "$url/commands")
printf '%s\n' "$receipt" | jq -e --arg id "$input" 'select(.input.id == $id)'
ev wait --timeout 90 --turn "$input" "$sid"
```

The chart is a Gantt chart. The server looks up each `ref` in this
session and supplies the image size, dimensions and media type.

## Inspect the result

```sh
ev show --input-status "$input" --json "$sid" | jq '{status, seq, turn}'
api "$url/incarnations/$life/records?after=0" |
    jq 'select(.type == "message") | .message.attachments[]?'
```

The first command checks delivery. The second reads the first page of
committed JSONL. For a longer session, advance `after` to the last
sequence number in each page until the response is empty. Read the
sequence before filtering. Each page holds up to 8 MiB of whole
records or one longer record. The [reader](../crates/ev-session/src/transcript_read.rs)
leaves dormant sessions unloaded. If the incarnation changed, stop
reading. Never switch to a file path to find a replacement journal.

Use `ev close "$sid"` when done. This example used an existing
directory, so the files remain in `$work`.

[HTTP API](http-api.md) | [Recover a lost reply](http-api.md#recover-a-lost-reply) |
[Documentation](README.md)
