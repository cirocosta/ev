# Assistants

An assistant keeps a conversation on one server. Return from another
client without remembering a directory or a session ID. Use a regular
[session](quickstart.md) for a job that ends when you archive it.

Each server has one default assistant. A named assistant has its own
conversation, name, instructions and optional project directory.
Two assistants can have the same name. Keep the profile ID to find
the assistant and a session ID to read a particular chapter.

## Talk to the default assistant

Use the [test server](quickstart.md#start-a-test-server) and a working
model login. For a terminal, run `ev assistant`. To print a reply and
exit, use `ev ask --id assistant`.

```sh
ev ask --id assistant 'Reply with the word ready. Use no tools.'
ev show --answer assistant
ev show --transcript --last 1 assistant
ev sessions --json assistant | jq '.[0] | {id, status, assistant}'
```

The first command opens a chapter and submits a turn. The last three
read it. Before first use, `ev show assistant` reports
`no open assistant chapter on the selected server`.

Use `--remote NAME` to select a different server. The assistant uses
the server's environment and its own working directory. Passing
`--cwd` to `ev assistant` fails. Check the daemon's executable path
and model login if a provider works in a local session but fails here.

Use `/quit` in the terminal to detach. The server decides when a chapter
ends. `ev close assistant` fails without opening a chapter. Closing an
open chapter by ID fails without taking control.

## Follow a chapter

The word `assistant` selects the current default chapter. A chapter has
a full session ID. Keep it when waiting on a particular turn, reading
earlier messages or inspecting question cards. These commands need `jq`.

```sh
row=$(ev sessions --json assistant | jq -e '.[0]') || exit 1
sid=$(printf '%s\n' "$row" | jq -er .id) || exit 1
ev questions list "$sid"
previous=$(printf '%s\n' "$row" | jq -r '.assistant.previous // empty')
if [ -n "$previous" ]; then
    ev show --transcript --last 2 "$previous"
fi
```

Chapter numbers start at 1. `previous` points to the preceding session.
A named chapter also carries `assistant.owner`, the assistant's ID.

The [server](../crates/ev-session/src/assistant.rs) checks the journal
size when a client opens the assistant. At 48 MiB an idle chapter can
give way to the next one. A running turn, queued input, working goal
or active child delays the change. An outstanding question card holds
the chapter open up to 56 MiB. Answer it before the chapter closes.

The next chapter keeps the model settings. It can use
[up to 32 recent messages](../crates/ev-session/src/assistant/history.rs)
from the earlier conversation. It includes human and voice inputs
and final replies, up to 24 KiB total and 8 KiB per message.
Refer to the earlier chapter for complete replies, tools and images.
Use `shell` with `action: "list"` to see any
[processes still running](tools.md#follow-a-process).

## Find a named assistant

List named profiles on one server. This can start the local daemon.
It never opens a chapter.

```sh
ev assistants --json | jq '.[] | {id, name, current}'
```

`current` contains `id`, `chapter` and `status`. It is null before
first use or if the latest chapter is closed or damaged. Pass the
**current session ID** to `ev show --answer ID`. Add `--remote NAME`
to both commands for a saved remote.

Check `ev help assistants` before using the short form. Older builds
can interpret `ev assistants` as a prompt. On this build it prints
assistant ID, session ID, status and name, separated by tabs. A profile
without a current chapter has `-` and `no-chapter` in the middle
columns. To send the word as a prompt, use `ev ask assistants`.

## Create a named assistant

In [Desk](desk.md) use **New assistant** in the sidebar. Choose the
machine, name, optional project folder and instructions. The folder
must exist on that machine. Tools can change files there. A project
directory does not restrict access to the rest of the machine.

For the same operation over the local socket, use the private test
server. The example leaves a profile and chapter on that server. It
needs curl, OpenSSL and jq. Keep the variables in the same shell.

```sh
api() {
    curl --silent --show-error --fail-with-body \
        --unix-socket "$EV_STATE/ev.sock" \
        -H "X-Ev-Client: assistant-guide-$$" \
        -H 'Content-Type: application/json' "$@"
}

catalog=http://localhost/v1/assistants
aid=$(openssl rand -hex 16) || exit 1
create=$(jq -nc --arg id "$aid" \
    '{id:$id, name:"Notes", instructions:"Answer in one sentence."}')
config=$(api --data "$create" "$catalog") || exit 1
ev assistants --json | jq --arg id "$aid" '.[] | select(.id == $id)'
```

Creating a profile leaves `current` null. A lost create reply is safe
to retry with the same ID and the same body. Generating a fresh ID
creates a second profile. Omitting `project` gives the assistant a
server-managed folder. To bind a project, set `project` to its absolute
path at creation. Replacing the directory can invalidate the binding.

To group an assistant with regular sessions in the
[Mac sidebar](macos.md#organize-sessions-and-assistants), give both
the same [label](http-api-routes.md#conversation-labels), such as
`project=ev`. The profile's `project` field still selects the working
directory. Changing a label leaves that directory in place.

Open the assistant before each new turn. Use the returned **session
ID** with the CLI. A saved session ID still points to the old chapter
after a rollover. Named assistants have a separate catalog, so ordinary
`ev sessions` listings and prefix searches omit them.

```sh
chapter=$(api -X PUT "$catalog/$aid/open") || exit 1
sid=$(printf '%s\n' "$chapter" | jq -er .id) || exit 1
ev assistants --json | jq -er --arg id "$aid" '.[] | select(.id == $id) | .current.id'
ev sessions --json "$sid" | jq '.[0] | {id, status, assistant}'
ev ask --id "$sid" 'Reply with the word ready. Use no tools.'
ev show --answer "$sid"
```

Use the profile **revision** to rename the assistant. The same rule
applies to `PUT /v1/assistants/{id}/instructions`.

```sh
rename=$(printf '%s\n' "$config" | jq -c '{revision, name:"Release notes"}')
config=$(api -X PUT --data "$rename" "$catalog/$aid/name") || exit 1
printf '%s\n' "$config" | jq '{id, name, revision}'
```

After a conflict or lost reply, read the catalog again and compare
the stored fields with your edit. A changed revision can mean someone
else saved changes. Review them before sending another update.

Named assistants cannot own [schedules](schedules.md). For the default
assistant, `ev schedules target` reads the open session ID and incarnation
without creating a chapter.

[API](http-api.md) | [Tools](tools.md) | [Documentation](README.md)
