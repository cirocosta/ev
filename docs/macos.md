# ev Assistant on Mac

Use the default assistant for short requests. Create a named assistant
to give recurring work its own instructions, folder and conversation.
Use Desk or the terminal for ordinary project sessions.

[Build and run](../apps/macos/README.md) |
[Server](../README.md) |
[HTTP API](http-api.md)

## Start a conversation

1. Open ev Assistant. It reads the local server on
   `$EV_STATE/ev.sock`. The default is `~/.local/state/ev/ev.sock`.
2. The app selects **Default**. If there is no chapter yet, click
   **Start Conversation**. Opening the window alone starts no
   conversation and takes no control. Use **Show Sidebar** to switch
   assistants.
3. Type a message and press Return. Try this with a configured model.

```text
Give me a three-step checklist for testing a search field.
Include a keyboard test. Use no tools.
```

In a terminal connected to the same server, read the answer.

```sh
ev show --answer assistant
```

`assistant` always names the default assistant. Selecting another
assistant in the window has no effect on the command.

| Keys | Action |
| --- | --- |
| Cmd-N | Create a named assistant |
| Cmd-R | Refresh the list |
| Ctrl-Cmd-S | Show or hide the assistant list |
| Cmd-Option-T | Show or hide Tasks |
| Cmd-Period | Stop the current turn |
| Return or Cmd-Return | Send a message or submit an answer |
| Shift-Return or Option-Return | Insert a line break |

Sending during a turn queues the message. The composer sends plain
text. A slash command here is a message to the assistant. Use the
terminal or Desk to switch models or Plan mode. The conversation shows
replies and questions. Tool calls and thinking stay out of the chat.

Click the plus button (**Attach Image**) to add a PNG, JPEG or GIF.
The app uploads each file to the chapter as soon as you select it.
A message can have eight images, up to 16 MiB each. A chapter can
store 128 MiB of attachments. Removing an image from the draft does
not undo the upload.

Scroll up to read while a reply arrives. Click **Latest** to follow
new output. Use the square stop button or **File > Stop Turn** to
interrupt the current turn. Quitting leaves work running on the server.

## Give a task its own assistant

Press Cmd-N. Use `Release notes` as the name and enter these instructions.

```text
Write for people upgrading the app. Start each entry with a verb.
Keep issue numbers. Ask before changing files.
```

Leave the folder blank to use the assistant's own directory. Choose
a folder to work there directly. Tools run with the server account's
access. A folder choice does not restrict them to that directory.

Click **Create**, then **Start Conversation**. Try a first draft.

```text
Summarize these changes in two bullets. Use no tools.
#37 Search now keeps keyboard focus after a refresh.
#42 Search finds matches in task reports.
```

Select the name in the toolbar to see the assistant ID, folder and
chapter. If names repeat, the sidebar shows the first eight characters
of each ID. Use the context menu to rename the assistant or edit its
instructions.

If another client saved first, compare **Your draft** with **On the
server**. Choose a version to edit. Only **Save** writes your choice.
After a lost reply use **Check Again** before retrying a create or edit.

## Follow delegated work

Give the assistant a bounded task. This example needs a provider and
server that support delegation. Choose a trusted repository as the
assistant's folder.

```text
Make a short plan for checking the build instructions in README.md.
Delegate one read-only check of the documented targets in the Makefile.
Do not run a build or change files. List any missing targets.
```

Open **Tasks**. The panel shows the current chapter's goal, plan steps
and delegated tasks when present. Use **Active** or **Finished** to
filter them. Search matches both task text and worker reports.

Click **View Report** to read or copy what a worker returned to the
parent. The server can shorten a long report. **Done** describes the
worker's turn. Check the report to find out whether the build passed.
A worker can finish while a plan step remains open.

## Work across clients

An assistant can span several sessions called chapters. Use **Show
Earlier Messages** to read the previous chapter. Return to the latest
chapter before writing. If the last one closed, choose **Continue in
a New Chapter**. Switching chapters leaves drafts with their original
conversations.

When another client has control, review the action before taking it.
**Take Control and Send** submits that message. **Take Control** on
a question lets you review the answer before sending it. The other
client loses control. Open assistant details and choose **Release
Control** to give it up.

A blocking question pauses the turn. Answer or decline it before
sending another message. If it arrives while you type a draft, press
Return to move to the question. The draft stays in the composer.
In an answer field, Return moves to the first unanswered question.
Once all fields have answers, Return submits them.

Other questions can stay open while work continues. Open a question
above the composer. **Cancel** leaves it open. **Close Question** closes
it immediately for everyone without sending an answer. You can send
a message in chat later. If the server recorded an answer but delivery
stopped, use **Resume** to continue that answer.

## Recover after losing a reply

1. Use **Check Status** in the composer or in **Drafts**.
   A queued message already has a receipt. Give it time to run.
2. If no receipt appears, review the conversation. From **Drafts**,
   choose **View Chapter** for the message. **Retry**, when available,
   reuses the original ID. A different history or Plan mode prevents
   replay. The app never repeats a control transfer automatically.
3. To make a separate request, choose **Edit…** in the composer,
   then **Edit as a New Message**. The first one may already have
   arrived. Discarding a local copy cannot cancel work on the server.

Unsent text lives in memory. Before posting a message or an action on
a nonblocking question, the app saves a private file under
`$EV_STATE/assistant-outbox/`. It can contain message text, answers
and image references. If the app cannot save the request, it does
not send it. Keep this directory private.

On relaunch, use **Check Status** for messages. The app checks saved
question actions when you connect to their chapter. Neither check
resends anything.

If **Server changed** appears, check which server owns the socket.
**Reconnect** loads its assistants. A saved request stays with its
original server, account and chapter.
