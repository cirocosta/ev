# Assistants

An assistant keeps a conversation on one server. Return from another
client without remembering a directory or a session ID. Use a regular
[session](quickstart.md) for a job that ends when you archive it.

Each server has one default assistant. A named assistant has its own
conversation, name, instructions and optional project directory.
Two assistants can have the same name. Use IDs in scripts.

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

Use `/quit` in the terminal to detach. `ev close assistant` fails.
The server manages when a chapter ends.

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
[recent text](../crates/ev-session/src/assistant/history.rs) from the
earlier conversation, up to 24 KiB total and 8 KiB per message.
Refer to the earlier chapter for complete replies, tools and images.
Use `shell` with `action: "list"` to see any
[processes still running](tools.md#follow-a-process).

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
        -H 'X-Ev-Client: assistant-guide' \
        -H 'Content-Type: application/json' "$@"
}

catalog=http://localhost/v1/assistants
aid=$(openssl rand -hex 16) || exit 1
create=$(jq -nc --arg id "$aid" \
    '{id:$id, name:"Notes", instructions:"Answer in one sentence."}')
config=$(api --data "$create" "$catalog") || exit 1
api "$catalog" | jq '.[] | {id:.config.id, name:.config.name, session:.current.id}'
```

Creating a profile leaves `current` null. A lost create reply is safe
to retry with the same ID and the same body. Generating a fresh ID
creates a second profile. Omitting `project` gives the assistant a
server-managed folder. To bind a project, set `project` to its absolute
path at creation. Replacing the directory can invalidate the binding.

Open the chapter explicitly. Use the returned **session ID** with
the CLI. Named assistants have a separate catalog, so ordinary
`ev sessions` listings and prefix searches omit them.

```sh
chapter=$(api -X PUT "$catalog/$aid/open") || exit 1
sid=$(printf '%s\n' "$chapter" | jq -er .id) || exit 1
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

Named assistants cannot own schedules. For the default assistant,
`ev schedules target` reads the open session ID and incarnation without
creating a chapter.

[API](http-api.md) | [Tools](tools.md) | [Documentation](README.md)
