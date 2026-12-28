# Work in a session

A session keeps the conversation and working directory on one server.
A turn starts with one piece of work, such as a prompt, and can include
several model calls and tool runs. Leaving the terminal keeps the session
open.

Use the [test server](quickstart.md), a working model login and `jq`.
Keep the variables in this shell.

```sh
lab=$(mktemp -d) || exit 1
printf 'blue\n' > "$lab/color"
ev ask --json --cwd "$lab" \
    'Read the file color. Reply with its contents. Do not edit.' > "$lab/reply.json" || exit 1
sid=$(jq -er .session "$lab/reply.json") || exit 1
printf '%s\n' "$sid"
ev show --answer "$sid"
```

## Find a conversation

```sh
ev sessions --last 5
ev sessions --plain --search color
ev sessions --top-level --status running,question
ev sessions --json "$sid" | jq '.[0] | {id, machine, cwd, status, turn}'
ev sessions --json "$sid" | jq '.[0] | {provider, model, effort, queued, shells}'
```

* `--last 5` lists the five newest matches across machines. The word
  `last` selects one open, top-level session in the current local
  directory. It skips assistants. Another client can change the result.
* `--search` matches part of the title or directory, ignoring case.
  To find a phrase in the messages, use [Find in Desk](desk.md).
* `--status` accepts `idle`, `running`, `question`, `provisioning` and
  `closed`. Join values with commas. `--top-level` excludes child
  sessions. A fork is a separate top-level session.
* Use a full ID in scripts. A prefix must identify one session. A
  local match takes precedence. If there is none, the CLI can search
  other machines. Use `--remote NAME` to [select a server](remote.md).

`ev sessions --json` prints an array, even with one ID. A filter can
leave the array empty. The default assistant appears in the list.
Look up [named assistants](assistants.md#find-a-named-assistant) separately.

`provider`, `model` and `effort` describe the next turn. Changing them
with `ev resume` or `ev ask --id` saves the change in the session.
`queued` and `shells` count queued inputs and running shells in the
last summary. A turn can finish while a shell keeps working. After a
restart, check [the input receipt](scripting.md#find-the-turn-that-took-an-input)
before you rely on those counts.

## Follow without taking control

Run this in a terminal. The server must be running.

```sh
ev resume --observe "$sid"
```

Look for `[observing]`. Type `/status` to see the session ID, machine,
directory, model and token counts. Use `/help` for commands available
in this mode. You can follow new messages and inspect the queue while
another client sends work. To write, detach and resume without
`--observe`.

Press `Ctrl-D` with an empty draft to detach. To clear a draft first,
press `Ctrl-C`.

## Continue from the terminal

```sh
ev resume "$sid"
```

This takes control. If another client takes it back, the terminal
switches to observing. Press Enter on a draft once to reclaim control.
Read the draft, then press Enter again to send it.

Try `Reply with the previous color in one word. Use no tools.`
The answer should be `blue`. Type `/help COMMAND` for details on any
slash command.

| Action | Key or command |
| --- | --- |
| Send while idle or steer the running turn | Enter |
| Queue a follow-up | Tab |
| Insert a newline | Ctrl-J |
| Search input history or files | Ctrl-R or Ctrl-T |
| Cancel a search or interrupt a turn | Esc |
| Inspect pending work | `/queue` |
| Read the saved plan | `/plan show` |
| List open sessions | `/resume` |
| Switch sessions | `/resume ID` |
| Send a literal prompt starting with `/quit` | `//quit` |
| Detach and leave work running | `/quit` or Ctrl-D on an empty draft |

## Fork a conversation

Use `/fork` to try a second approach. ev switches to a new session
and copies history through the most recent recorded message. Use
`/fork Give a second example.` to send a prompt in the copy.

The two conversations can **edit the same files**. A fork copies
history, shares the working directory and gets its own session ID.
Use [separate workspaces](workspaces.md) for independent edits.

Fork after a completed reply to keep its result and recorded usage.
Only the original session reports that turn as new work. The copy
does not raise another Finished notification or start a second audit.
The [copy stops at the selected message](../crates/ev-session/src/lifecycle/fork_history.rs).
If you fork partway through a turn, the copy can show `turn interrupted`.
The original keeps running. Later messages and queued work stay there.
Use `/resume ID` with the ID you printed earlier to return to it.

## Inspect and close

Type `/quit` to return to the shell. Inspect the original conversation.

```sh
ev show --transcript --last 2 "$sid"
ev show --transcript --last 2 --json "$sid" |
    jq '.[] | {turn, status, input, answer}'
```

`ev show --answer` reads the last **ended** turn. A newer one can
still be running. Use `ev wait --turn TURN ID` to read a specific
result. See [Scripting](scripting.md) for exit codes and question replies.

When finished with the original example, archive it by its full ID.
This stops work without prompting. It leaves the directory you made
with `mktemp` in place. A fork stays open until you close it separately.

```sh
ev close "$sid"
ev show --answer "$sid"
cat "$lab/color"
```

For `--input` sessions, [save your files first](workspaces.md#close-a-session).
Closing the session can delete its workspace. To remove history as
well, see [Delete history](workspaces.md#delete-history).

[First session](quickstart.md) | [Assistants](assistants.md) | [Documentation](README.md)
