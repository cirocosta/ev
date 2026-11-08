# Composer

The composer is the message input in the viewer, ev's macOS desktop app.
It sits beneath a session's feed. Use it to send or queue messages, attach
images, answer questions, and start voice. Read [Viewer overview](README.md)
and [Feed](feed.md) first. A session is one unit of agent work owned by the
ev server; the feed displays that work.

## Mental model

A turn runs from the input the model gets to its final reply. Enter steers:
it delivers your input to the running turn or starts one when idle.
Cmd-Enter queues input for the next turn.

On the new-session screen, the composer holds a new-session draft. Sending
its first message creates the session; read [Workspace](workspace.md).

Three pieces cooperate: `Editor` holds text, `SessionView` interprets keys
and talks to the server, and `Composer` draws what you see from both.

`Editor` is an ev-gui entity (app-owned state; read
[App and entities](../ev-gui/app-and-entities.md)) in `ev-view-ui`.
`SessionView` owns one session's feed and composer. Implementation:
[editor.rs](../../crates/ev-view-ui/src/editor.rs) and
[session.rs](../../crates/ev-view/src/session.rs).

```mermaid
flowchart LR
    editor["Editor (ev-view-ui)"] -->|"EditorEvent: Send, Queue, Pasted, EditDraft"| view["SessionView"]
    view -->|"message: ev_protocol::Input, STEER or QUEUE"| server["ev server"]
    view -->|"each render"| presentation["Composer presentation"]
    presentation -->|"draws"| editor
```

The editor numbers each text change with a revision. `Editor::apply_draft`
replaces text only if that revision still matches. Clearing a message after
the server accepts it, or saving from the draft editor, cannot overwrite
newer typing. Review comments and question answers use separate editors,
leaving the message draft intact.

One mode at a time sets the composer's label, icon, and accent color.
Modes follow your task: `/search` searches this session's feed
([Search](feed.md#search)); a fork continues a recorded message independently
([Forks](forks.md)); a goal is an objective the model works toward until
Jev, ev's judge, verifies it. While Jev checks the work, the goal is auditing.
[Plan mode](planning.md) drafts and reviews a plan before implementation.
Search, question answers, and review comments take over first; otherwise,
`Mode::of` chooses:

```mermaid
flowchart TD
    override["Active search, question answer, or review comment takes over first"] -.->|"otherwise"| search{"Text exactly /search?"}
    search -->|"yes"| search_mode["Search"]
    search -->|"no"| fork{"/fork command?"}
    fork -->|"yes"| fork_mode["Fork"]
    fork -->|"no"| planning{"Plan mode on?"}
    planning -->|"yes"| plan_mode["Plan"]
    planning -->|"no"| active{"Goal working or auditing?"}
    active -->|"yes"| goal_mode["Goal"]
    active -->|"no"| paused{"Goal paused?"}
    paused -->|"yes"| paused_mode["GoalPaused"]
    paused -->|"no"| draft_goal{"/goal command?"}
    draft_goal -->|"yes"| goal_mode
    draft_goal -->|"no"| draft_plan{"One-line /plan command?"}
    draft_plan -->|"yes"| plan_mode
    draft_plan -->|"no"| compose["Compose"]
```

`GoalPaused` keeps the goal color and adds **Goal paused**. Verified or
cleared goals do not select goal presentation by themselves. See
[composer.rs](../../crates/ev-view/src/composer.rs).

Effort selects a reasoning level: `minimal`, `low`, `medium`, or `high`; the
`claude` adapter offers only `low`, `medium`, and `high`. A fork draft
accepts an optional first prompt and replaces model and effort pickers
with **Inherited session settings**. Send creates the fork; Escape cancels.

## What the composer shows

- Waiting rows: **Sending** means input is on its way. **Queued** means the
  server records it but it has not run. **Steering** marks Enter input held
  for the running turn. Accepted input has a remove control.
- The [Plan mode](planning.md) line: **Implement until verified** and a
  circular-arrow button, **Recheck plan**.
- A resume link when a question still waits after you leave its form.
- Slash-command chips, or a **Send review** chip while
  [Review comments](panels.md#review-comments) wait.
- Attachment chips, the voice bar, and the editor.
- A footer with model and effort pickers, shortcut hints, control status,
  **Stop**, and **Send**. Controls wrap onto another row in narrow views.

Hints follow your bindings. Defaults also include Shift-Enter for a newline
and Ctrl-G for the draft editor. Customize them in [Commands](commands.md).
Implementation: [model.rs](../../crates/ev-view/src/shortcuts/model.rs).

## Sending and control

Only one client at a time can send to a session; the others observe. The
controller can be this viewer, another viewer, a parent session, or a
terminal client. Read [Control](../getting-started.md#control).

The footer uses the other controller's client ID: `ev-view-` prefixes show
**another viewer**, `subagent-` prefixes show **its parent session**, and
other IDs show **a terminal**. An unnamed controller (`?`) shows **another
client**. See `who` in [composer.rs](../../crates/ev-view/src/composer.rs).

Existing-session messages follow `SessionView::send` in
[composing.rs](../../crates/ev-view/src/session/composing.rs):

1. Refuse while an image annotation ([Canvas and markup](canvas.md)) is
   open, the message input is hidden, or a previous submit holds the draft.
2. Run a matching slash command instead of sending it as a message.
3. Trim the text, include waiting review comments, and collect ready
   attachments. An uploading or failed image blocks submission and shows
   a notice.
4. If another client has control, Enter asks you to press Enter again to
   take control and send. The **Take control and send** button takes
   control on its first click.
5. Submit an `ev_protocol::Input` with mode `STEER` for Enter or `QUEUE`
   for Cmd-Enter. Apply a changed model or effort before submission.

Goal, Plan mode, stop, and voice-start commands also ask for takeover
confirmation. **Stop**, Escape when it stops a turn, answers, and approvals
take control on the first action; their controls or forms explain it.

Send, stop, and answer calls run in order; a stop cannot overtake an earlier
send. During a turn, the empty composer shows **Steer the running turn**.
See [steering.rs](../../crates/ev-view/src/session/steering.rs).

Failed sends retain drafts and images and show a notice. Retry is manual.
Retrying unchanged text and images reuses the input ID, avoiding duplicates
after a lost response. Acceptance clears only the sent revision and images.
Setup is session creation and first-message delivery. After creation, a
failed first message stays in setup for retry, separate from your next draft.
See [starting_origin.rs](../../crates/ev-view/src/root/starting_origin.rs).

## Slash commands

Slash commands are viewer actions you type in the composer, such as `/goal`.
[Slash commands](commands.md#slash-commands) lists them. Matching suggestions
appear as chips from [commands.rs](../../crates/ev-view/src/commands.rs).

A chip can run a command, fill in its name and a space to pick an argument,
run it with an argument, or explain why it cannot run without changing
the draft (`Pick` in [commands.rs](../../crates/ev-view/src/commands.rs)).
Most commands handled in the viewer clear their text at once. Text after
`/fork` becomes the fork's first prompt. `/goal`, `/plan`, `/stop`, and
`/voice` keep their text until the server accepts the request, so a failure
leaves it for retry. Header and toolbar actions never clear your draft.

Setting, editing, or resuming a goal requires the server's `goals`
capability (`GoalSupport`). It is available when the Decisions role, the
settings role that turns Jev on, resolves to a connection with an API key.
Read [Enable Jev](../decide.md#enable-jev) for setup. Pausing or clearing an
existing goal works without it.

## Goal header

An uncleared goal's header atop the feed shows a one- or two-line title
and status. If space permits, **Turn N of M** shows turns used against budget.
It offers **Pause** or **Resume** as needed, and **View goal** (or **View
accepted plan** after acceptance). **Scope changed** means the accepted plan
and objective differ. See [goal.rs](../../crates/ev-view/src/goal.rs).

The overflow menu offers **Verification history**, **View current goal**,
**Open plan draft** after acceptance, **Edit goal** while working, auditing,
or paused, and **Clear goal**. **Edit goal** fills `/goal edit <objective>`
unless the composer has text or a submit is in flight. The view button,
**View current goal**, and **Verification history** open the
[read-only goal reader](planning.md#read-the-goal-while-it-runs), not an
expanded header. Read [Jev verdicts](panels.md#jev-verdicts) for audit results.
Implementation: [judging.rs](../../crates/ev-view/src/session/judging.rs).

## Attachments and screenshots

Paste images with Cmd-V or drop image files onto the session. Pasted images
receive names such as **Screenshot 1**. Non-image files show "Only images
can be attached" and are skipped. Attachment chips track `Upload` states in
[attaching.rs](../../crates/ev-view/src/session/attaching.rs).

The viewer applies its own 8 MiB upload budget before sending; read
[Images](documents.md#images) for preparation and encoding rules.

```mermaid
stateDiagram-v2
    [*] --> Preparing
    Preparing --> Uploading: existing session
    Preparing --> Local: new-session draft
    Preparing --> Failed: preparation error
    Uploading --> Ready: upload accepted
    Uploading --> Failed: upload error
    Local --> Uploading: session created, image not in first message
    Local --> [*]: sent with session creation
    Failed --> Uploading: retry prepared bytes in existing session
    Failed --> Preparing: retry from source
```

Preparation runs off the UI thread. The first message's `Local` images
upload during setup; images added later upload once setup completes.
Retry reuses prepared bytes or prepares the source again; before creation,
prepared retries stay `Local`. If an interrupted upload has no source,
remove it and select the original again. Successful uploads cache the
thumbnail so sent messages can display it without a download.

The pencil icon, **Draw a canvas**, opens a blank sheet. Applying annotation
uploads a new attachment in an existing session; before creation it stays
local. It never changes a sent image. Finish or cancel annotation before
sending. See [Canvas and markup](canvas.md).

## The draft editor

Ctrl-G (`composer.edit`) captures the draft's text and revision and opens
an in-memory `FileEditor` below the feed. This modal, Vim-like
[file editor](documents.md#the-file-editor) opens in **NORMAL** mode.
Implementation: [draft_editor.rs](../../crates/ev-view/src/draft_editor.rs).

The split starts at half height and resizes between 20 and 100 percent;
double-click its handle to reset it. Cmd-Enter saves and closes. Cmd-W
closes a clean draft; unsaved changes or ongoing text composition trigger
**Save changes before closing?**, with **Keep Editing**, **Discard Changes**,
and **Save and Close**. Its `:w` saves; `:q!` discards and closes.

Newer composer edits block saving: "The composer changed. Copy your edits
before closing; its newer draft was not replaced."

## Questions

The model's `ask` tool sends you one or more questions to answer.
The session waits in `question` status; read [Session tools](../tools.md).
The answer form opens automatically only if nothing local would be
displaced: no nonblank message, attachments, annotation, pending send or
save, open or failed fork draft, unsaved file or draft-editor changes, or
review comments. The composer must be visible, Plan mode off, and no goal
active. Paused goals do not block it. Otherwise, select **Answer in composer**
in the feed. See [asking.rs](../../crates/ev-view/src/session/asking.rs).

The form shows one question and its position. With options focused,
letters select A, B, and subsequent options using your keyboard layout;
Left moves back. Multiple-choice questions keep several picks; single-choice
questions keep the last pick. Selecting an existing pick removes it.
An answer editor preserves the message draft; **Message mode** returns to it.

Enter moves to the next question. After the last one, it sends your answers
to the server (`client.answer`).
Escape switches between the options and the answer field. The question,
its hint, and its options sit in a scrollable block above the answer field.
See [question.rs](../../crates/ev-view/src/question.rs).

## Mentions in a new session

In a new-session draft, type `@` to choose working context from the picker
in [new_session.rs](../../crates/ev-view/src/new_session.rs). Its groups
include **Projects**, **Repositories (copies)**, **Folders (copies)**,
**Directory (in place)**, and **Previous work (closed sessions only)**.
It also offers **Use existing directory...**, **Copy Git repository...**,
and, on local servers, **Choose folder...**. Read [Workspace](workspace.md)
for projects, which organize sessions without a repository or directory.

Accepting an entry writes an `@kind:label` token and records a `Mention`
with an opaque key. The key identifies the reference; editing inside the
token drops that identity. At most one project may organize the session.
On submit, `freeze` resolves mentions into a project ID, an optional working
directory, and inputs: named sources the server copies into the session's
working directory. Each is a `VolumeInput` with a unique, filesystem-safe
name. Read [Inputs](../sessions.md#inputs).
Directory sessions work in place in one directory, without copied inputs.
Projects may still organize them.

## Voice and sound

Voice is a spoken conversation with one session: you talk, and replies
play back as speech. The local ev server owns the microphone. Each viewer
window has at most one voice conversation at a time, represented by the
`Voice` entity in its `VoiceHub` global. Start with `/voice` or `app.voice`
(no default key). Starting takes control; active voice does not block typed
sends. See [voicing.rs](../../crates/ev-view/src/session/voicing.rs) and
[voice.rs](../../crates/ev-view/src/voice.rs).

The voice bar reports **Connecting**, **Listening**, **Speaking**, **Muted**,
or **Voice stopped**. Its meter draws without redrawing the feed or sidebar.
Computer-wide [Dictation](dictation.md) is independent and can run with voice.

On macOS, the viewer selects one of four bundled cues for unread notifications:
error for failures and important machine notices; attention for approvals,
questions, Jev verdicts, and important goals; success for other goals; ready
for finished turns. The server's `quiet` mark means no sound. One cue plays
at a time with at most one pending; priority follows that order, highest first.
In **Settings** > **General** > **Notifications**, switch **Sounds: On** to
**Sounds: Off**, then select **Save**, or set `EV_VIEW_SOUNDS=0` before launch.
See [sound.rs](../../crates/ev-view/src/sound.rs) and
[settings.rs](../../crates/ev-view/src/settings.rs).

## Pitfalls and invariants

- Keep policy in `SessionView`; derive `Composer` from current state.
- Use revision-checked `apply_draft` to clear or replace message text.
- Use `panes.box_changed()` so keystrokes do not redraw the feed pane.
- Keep message bindings in the `Editor && Composer` keymap context, separate
  from other text fields' bindings. Read
  [Where the bindings live](commands.md#where-the-bindings-live).
