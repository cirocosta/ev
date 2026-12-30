# ev Assistant on Mac

Use the default assistant for short requests. Create a named assistant
to give recurring work its own instructions, folder and conversation.
Open ordinary sessions from Desk or the terminal alongside your
assistants. Use a shared label to keep related conversations together.

[Build and run](../apps/macos/README.md) |
[Server](../README.md) |
[HTTP API](http-api.md)

## Start a conversation

1. Open ev Assistant. It reads the local server on
   `$EV_STATE/ev.sock`. The default is `~/.local/state/ev/ev.sock`.
2. The app selects **Default**. If there is no chapter yet, click
   **Start Conversation**. Opening the window alone starts no
   conversation and takes no control. Use **Show Sidebar** to switch
   conversations.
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
| Shift-Cmd-N | Create a regular session |
| Cmd-K | Find and switch conversations, even with the sidebar closed |
| Cmd-U | Choose images |
| Cmd-V | Paste text or a screenshot into the draft |
| Cmd-B | Show or hide the conversation list on the left |
| Cmd-R | Show or hide Tasks on the right |
| Shift-Cmd-R | Refresh the conversation list |
| Shift-Cmd-D | Start or finish dictating a draft |
| Hold left Option-Space | [Dictate into another app](#dictate-into-another-app) after setup |
| Cmd-Period | Stop the current turn, or interrupt speech during a call |
| Return or Cmd-Return | Send a message or submit an answer |
| Shift-Return or Option-Return | Insert a line break |

Ctrl-Cmd-S and Cmd-Option-T also toggle the conversation list and Tasks.
In a narrow window, Tasks opens in a popover.

Sending during a turn queues the message. The composer sends plain
text. A slash command here is a message to the assistant. Use the
terminal or Desk to switch Plan mode.

The composer grows as you type. After ten lines, scroll inside it.

### Organize sessions and assistants

Press Cmd-B. The sidebar shows top-level sessions and assistants on
this Mac. An assistant has one entry across all its chapters. Use
**Archived** to read closed sessions and **Back to Active** to return.

The Mac app uses each session's `incarnation` to keep drafts and
actions tied to the right conversation. If an older session has no
incarnation, open it in Desk or on iPhone. It won't appear in the
Mac sidebar or Quick Switch.

1. Click the plus next to **Group by Project**. Enter `ev`.
2. Drag an assistant and a session into **ev**. Both now have
   `project=ev`. The working folders, other labels and open conversation
   stay the same. Use **Undo** to reverse the last move.
3. Right-click a row and choose **Edit Labels**. Add `area` with
   the value `macOS`. Change **Group by** to `area` to see a different
   arrangement of the same conversations. **Other Key** accepts a
   key of your choice.

Drop on **No project** to remove only `project`. Drop on the **New
project** target above the list to name a group as you move. Empty
groups last for the window. Once a conversation has the label, the
server keeps it. The row menu also offers **Move to project**.
Use the plus on a group heading to create a session or assistant
with its label already set.

Search by name, folder, or exact `key=value`. For example,
`project=ev scroll` finds matches for `scroll` in **ev**. Use
`area=` to find any value of `area` and `team="Mac UI"` for a value
with spaces. Quote a title fragment such as `"x=y"` to search for
the text literally. Use `\"` for a quote inside a value. Label keys
and values are case-sensitive.

In **Quick Switch**, use the arrow keys and Return. Press Escape to
stay where you are. From a session, the back arrow in the toolbar
returns to the last assistant. Switching keeps drafts separate and
remembers where you were reading in recent conversations. If you
leave a blocking question half answered, your answer stays in this
window while the same question is still open.

### Choose the model and effort

1. Click the conversation title or wave icon in the toolbar.
2. Open **Model**. The current provider's models appear first. Open
   another provider's submenu to switch providers.
3. Choose a model. If it can't use the current effort, choose an
   effort in the submenu. To change only the effort, use **Effort**.

For a Claude model missing from the list, choose **Other Model…**
under the Claude connection. Enter an exact ID such as
`claude-fable-5-2`. Choose an effort if prompted and click **Use Model**.

The checkmark follows the server's saved choice. A running turn
finishes with its original settings. The new settings apply to the
next turn and carry over to the assistant's next chapter. Other
assistants keep their own settings.

If both controls stay dimmed, open the latest chapter and check
[who has control](#work-across-clients). **Unknown** means the
conversation has no recorded value for that field.

### Send a screenshot

1. Press Ctrl-Shift-Cmd-4 and drag across the part of the screen to share.
2. Press Cmd-V in the composer. You can keep typing as the preview loads.
   Paste another screenshot to add it to the same message.
3. Check the previews. Click the cross on an image to remove it.
4. Press Return when the uploads finish.

Use Cmd-U or the plus button to choose one or more PNG, JPEG or GIF
files. The app converts pasted TIFF images to PNG. If the clipboard
contains both text and a preview of that text, it pastes the text.

Each message can have eight images. Each upload must fit in 16 MiB
and measure at most 8192 pixels per side. The app reports when it
reduces a large screenshot to fit. Pasted images waiting to upload
share a 64 MiB limit. If you hit it, wait for the previews to appear
or paste fewer images at once.

Selecting or pasting an image uploads it to the current chapter.
Removing the preview leaves the upload on the server. Each chapter
can store 128 MiB of attachments.

### Follow a reply

Scroll up to read while a reply arrives. Click **Latest** to follow
new output. Use the square stop button or **File > Stop Turn** to
interrupt the current turn. Quitting leaves work running on the server.

### Inspect the work

Click a summary such as **Read 3 files** to see the calls in order.
A progress note groups the calls it introduces. Click the note to fold
just those calls. A failed command shows its exit code when available.

**Reasoning** shows any public summary the provider supplied.
**First output in 4s** measures the wait for the first output from
that request. It includes retries.

Right-click a detail and choose **Copy** to copy its label. Command
arguments, full paths and tool output stay out of these labels.
Use `ev show --transcript --last 1 SESSION` to review the latest turn
from a terminal.

### Explore the workspace

Click a citation such as `Sources/Cards.swift:18-20` to preview the
current file above your draft. You can also expand a tool summary
and click **Preview File** beside a successful file read or edit.
Press Esc to return to the same place in chat, or click **Show in
Files** to browse the chapter's folder.

| Shortcut | Action |
| --- | --- |
| Cmd-1 | Show Files. Expand folders to see their contents and Git status. |
| Cmd-2 | Show Changes. Select a recorded edit and switch between Diff and Source. |
| Cmd-0 | Toggle the navigator. In a narrow window it opens over the file. |
| Cmd-P | Open Quickly. Type a name or a path, optionally followed by `:18` or `:18-20`. |
| Cmd-[ | Return to chat. |

Click **Open in Separate Window** to keep the file beside the
conversation. Changing chapters closes that window. **Changes**
compares each recorded edit's starting text with the working file.
A shell command can change a file without recording an edit.
Use **Reload Workspace** to check for new files and refresh the diff.

To ask about a passage, click the first line and Shift-click the last.
Click **Ask About Lines**. The draft now has a reference you can reopen
or remove. When you send, the message includes the relative path and
line numbers. This does not attach the file. In a diff, only lines in
the working file have current line numbers.

The browser is read-only. It uses the chapter's server and stays inside
its workspace. It can preview UTF-8 text up to 2.5 MiB and PNG, JPEG,
GIF or WebP images up to 8 MiB. If the app asks you to update the
server, use a server with the `workspace-preview-v1` capability.

## Dictate a draft

The Mac sends audio through the [local ev server](dictation.md#local-socket)
to Codex. Sign in on this Mac with `codex login`. Run `ev view settings`
and check **Defaults > Dictation**. Use an enabled Codex subscription.
Dictation works with Siri and macOS Dictation off. It needs microphone
access and a network connection.

1. Hold the microphone button. Speak when **Dictating** appears.
   For hands-free input, press Shift-Cmd-D instead.
2. Release the button or press Shift-Cmd-D again. Capture stops.
   **Transcribing** means ev is waiting for Codex to confirm the text.
   Capture also stops after five minutes.
3. Review the draft. The final words replace the selection or appear
   at the cursor. Cmd-Z undoes the edit. Press Return to send.

Switching apps during capture cancels dictation. Once **Transcribing**
appears you can switch apps. The confirmed text goes into the same draft.
Press Esc or click cancel to discard the recording, even while transcribing.

If the connection fails, the preview disappears and the draft stays
unchanged. If the server lacks `/v1/dictation`, install the current
ev build and [restart the server](server.md#restart-or-stop).

Right-click the microphone or choose **Voice > Choose Microphone**
before you start. The choice applies to dictation and Live Voice.
**System Default** follows the Mac's input setting. Selecting a device
in ev leaves the system setting alone.

## Dictate into another app

Open **Voice > Dictate Anywhere** in ev Assistant and turn on the switch.
The shortcut is off by default. If you used it in Desk, enable it here
and quit older copies of Desk that still handle the shortcut.

Allow **Microphone** to capture speech and **Accessibility** to handle
the shortcut and insert text. If you denied a permission, use **Open
Settings** to change it in **Privacy & Security**. Return to ev and look
for **Ready to dictate**. Leave ev Assistant running. This uses the same
[microphone and Codex subscription](#dictate-a-draft) as the composer.

1. Put the cursor in an editable text field, or select words to replace.
2. Hold **left Option** and **Space**. Start speaking when you see
   **Listening**. The preview stays beside the cursor. If the editor
   supplies no cursor position, watch for a waveform above the Dock.
3. Release either key. Recording stops and the confirmed text replaces
   the selection. To discard the recording, press **Esc** before the
   text is inserted. You can do this while ev is transcribing.

Switching apps or moving the selection cancels dictation. Password fields
and editors that cannot replace selected text through macOS Accessibility
are unavailable. ev leaves the clipboard alone. Finish an active voice
call or composer recording before using the shortcut.

## Talk to the assistant

Live Voice sends audio through the local ev server to Codex. Spoken
requests go straight to the assistant. Use dictation when you want
to review the words first.

1. On this Mac, sign in with `codex login` if needed. Run
   `ev view settings`. In **Defaults**, set **Realtime** to **Enabled**.
   Select a Codex subscription connection and click **Save**.
2. Open a conversation. Send or clear the draft, including attachments.
   Wait for the current turn to finish and answer or close any question.
3. Click the waveform or press Ctrl-Cmd-V. Allow microphone access.
   Wait for **Listening**, then try "Summarize our last exchange in
   one sentence."
4. Switch to another app. The call stays connected. Use the microphone
   in the menu bar to mute, interrupt, end the call or show ev Assistant.

With ev Assistant in front, use these keys.

| Keys | During Live Voice |
| --- | --- |
| Shift-Cmd-M | Mute or unmute the microphone |
| Cmd-Period | Interrupt the spoken reply |
| Option-Cmd-Period | Stop the running turn |
| Shift-Cmd-E | End the call |
| Esc | Cancel a connection or dismiss an interruption |

Hiding or minimizing the window keeps the call and its mute setting.
Closing the window or changing chapters ends the call. The app also
ends the call when the Mac or its display sleeps, the screen locks
or you switch users. Start a new call when you return. If you leave ev
during a permission prompt, start again after granting access.

If the connection or audio device drops and **Interrupted** appears,
click **Rejoin** to resume. The app never rejoins on its own.

Captions appear as you speak. The conversation keeps the lines the
server records. When the room ends, ev warns if a final caption has
no matching line in the current chapter. A late match clears the
warning. Partial captions disappear without a warning.

### Check the server without starting a call

Open a conversation with the default assistant before running this.
The request reads the Realtime configuration. It reserves no room
and uses no microphone.

```sh
id=$(ev sessions --json assistant | jq -er '.[0].id')
curl --fail-with-body -sS --unix-socket "${EV_STATE:-$HOME/.local/state/ev}/ev.sock" \
    -H 'X-Ev-Client: voice-check' \
    "http://localhost/v1/sessions/$id/voice/rooms"
```

`"ready"` means the server found a Realtime configuration. It does
not verify a working login, contact the provider or test the audio
device. `"disabled"` means the role is off. For HTTP 400, read the
response and check the connection and login. See
[Live Voice rooms](voice-room-protocol.md) to test admission on a
disposable server.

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

Select the name in the toolbar to see the folder and chapter.
Click **Copy Assistant ID** beside the turn count to copy the full
ID. If names repeat, the sidebar shows the first eight characters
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
**Reconnect** loads its conversations. A saved request stays with its
original server, account and chapter.
