# The composer

The composer is the message box under a session's feed. You use it to send
messages, run slash commands, attach images, answer the model's questions,
write review comments, dictate, and talk by voice. This page explains the
building blocks and their rules: a draft is never lost, nothing sends while
a dictation holds the box, and control never changes hands silently.
For the feed, see [feed.md](feed.md); for key bindings, see
[commands.md](commands.md).

Three terms recur. *Control*: a session takes input from one client at a
time, its controller, which may be another viewer, a parent session, or a
terminal. *Plan mode*: a session setting in which the model writes a plan
before implementing (`/plan`). *Jev*: ev's independent completion auditor,
which judges whether a `/goal` is done ([panels.md](panels.md#jev-verdicts)).

## Mental model

The text box is a `gpui` entity, `Editor`, from `ev-view-ui`
([editor.rs](../../crates/ev-view-ui/src/editor.rs)). It knows nothing about
sessions. It turns keys into `EditorEvent`s (`Send`, `Queue`, `Interrupt`,
`Complete`, `Move`, `Pasted`, `EditDraft`) and leaves meaning to its owner,
`SessionView`, which builds it in
[session.rs](../../crates/ev-view/src/session.rs):

```rust
// real, from session.rs
let editor = cx.new(|cx| Editor::new(PLACEHOLDER, cx).composer().with_images());
```

`.composer()` sets the key context to `Editor Composer`, so the box uses the
customizable composer bindings. `.with_images()` lets Cmd-V with an image
hand the image to the owner instead of dropping it.

On each render, `SessionView::composer` in
[session/composing.rs](../../crates/ev-view/src/session/composing.rs) fills
a plain struct, `Composer` from
[composer.rs](../../crates/ev-view/src/composer.rs), and renders it. It
borrows the editor and the model and effort choice, and owns copies made for
this frame: mode, chips, the voice bar and other elements, who has control,
waiting input, and a notice. Its `Mode` is "presentation derived from the
draft and session, never a second mode state". Before building it,
`SessionView::composer` prefers search, comment, then question input. Comments
use a separate buffer and save locally; message and answer drafts stay intact.

```mermaid
flowchart LR
    editor["Editor (ev-view-ui)"] -- "EditorEvent" --> box["SessionView::box_events"]
    box --> send["send, slash_key, escape"]
    box --> attach["attach_pasted"]
    box --> draft["edit_draft"]
    send --> worker["Steering worker"] --> server["ev server"]
    state["SessionView state"] --> composer["Composer struct"] --> frame["Rendered box"]
```

## What the box shows

From top to bottom, `Composer::render` draws:

- Waiting rows: input on its way (`Sending`) or recorded and not yet run
  (`Queued`, or `Steering` while a turn runs). Recorded rows have a remove
  button that calls `SessionView::discard`.
- A Plan mode line with the plan's path; clicking it opens the plan.
- A "Resume answering" link after you left a question form.
- Command chips while the box holds a `/` command, or a "Send review" chip
  while review comments wait (see [feed.md](feed.md)).
- The field: attachment chips, the voice or dictation bar, and the editor.
- A footer with model and effort pickers, hints, control status, Stop, and Send. Controls wrap.

The border color follows `Mode`: `Compose` ("Message"), `Search`,
`Answer`, `Comment`, `Goal`, `Plan`. Only `Compose` has no mode icon.
`Mode::of` derives the mode from the text (`/goal ...`
or a one-line `/plan ...`) and from whether Plan mode or a goal is active.
The hint follows your bindings: `shortcuts::hints::composer` says "Enter to
send, Cmd-Enter to queue, Ctrl-G to edit" with the defaults
([shortcuts/hints.rs](../../crates/ev-view/src/shortcuts/hints.rs)). On
macOS, unless a voice is on or command chips show, a microphone button takes
the hint's place ("Click to dictate, or hold left Option-Space").

## Sending and control

`SessionView::send(queue, take, cx)` in
[session/composing.rs](../../crates/ev-view/src/session/composing.rs) is
the one path for a message. In order, it:

1. Refuses while an image annotation is open, a dictation runs, or a
   previous submit is in flight.
2. Lets a `/` command run instead (`send_slash`).
3. Trims the text, attaches waiting review comments as a review, and
   collects attachments with `Attaching::ready`, which fails with a notice
   while an image is uploading or failed.
4. If another client has control, sets `Confirm::Send` and asks you to
   press Send again; the second press, or "Take control and send", claims
   control.
5. Builds an `ev_protocol::Input` with mode `STEER` (Enter) or `QUEUE`
   (Cmd-Enter) for the steering worker. A changed model or effort goes
   first, with `client.configure`.

`STEER` sends now, into the running turn or as a new turn; while a turn
runs, the empty box's placeholder reads "Steer the running turn". `QUEUE`
waits for the next turn.
Calls that need control (sending, stopping, answering, closing) run one at
a time, in order, on one worker in
[session/steering.rs](../../crates/ev-view/src/session/steering.rs), so a
stop pressed after a send cannot overtake it.

A failed send never left the box: the draft and its attachments clear only
once the server accepts the input, and a notice says why. Nothing retries on
its own. `unsent` keeps the failed input's id, and pressing Send again with
unchanged text and attachments reuses it (`send_id`), so a request that did
reach the server is not recorded twice. Only the first message handed over
from a new-session draft goes through `sent`, which on failure stacks that
text back above any newer draft. Clearing is per revision:
`Editor::draft_snapshot` returns the revision sent, and `finish_draft` calls
`Editor::apply_draft(revision, "")`, which refuses if you typed since.

`Control::of` maps the controller id to `Mine`, `Free`, or `Other(id)`, and
`who` names the other side: `ev-view-` ids are "another viewer",
`subagent-` ids "its parent session", anything else "a terminal". The
footer then shows "Control retained by ...". The `/goal`, `/plan`, `/stop`,
and voice-start commands use the same press-again confirmation
(`Confirm::Run`). The Stop button, Esc, and approvals instead claim control
on the first action; the button says so first ("Take control and stop",
"Answering takes control from ...").

## Slash commands

Typing `/` makes `commands::suggest` in
[commands.rs](../../crates/ev-view/src/commands.rs) produce `Suggestion`s,
drawn as at most `MAX_CHIPS` (12) chips. While they show, the editor is in
suggesting mode (`Editor::set_suggesting`): the arrow keys move the
highlight and wrap, Tab or Enter picks, and Esc clears the box.

| Command | What it does (from `COMMANDS`) |
|---|---|
| `/model`, `/effort` | Switch the model or reasoning effort |
| `/stop` | Stop the running turn |
| `/goal` | Keep working toward an objective until Jev verifies it |
| `/plan` | Plan before implementing (`/plan on`, `/plan off`) |
| `/voice` | Talk to this session (`on`, `off`, `end`, `mute`, `unmute`) |
| `/fork` | Compose a fork from the last message |
| `/fold`, `/unfold`, `/timeline`, `/changes`, `/files` | Change what the session view shows |
| `/new`, `/rename`, `/archive`, `/help` | New session, rename, archive directly, list commands |

A `Pick` says what a chip does: `Run`, `Choose` (write the name and a space
to show choices), `With` a choice, or `Unavailable`, which explains why
without touching the draft. `/goal` is unavailable until the server reports
goal support (`GoalSupport`). Local commands consume the text at once;
`/goal`, `/plan`, `/stop`, `/voice`, and `/fork` keep it until their request
is accepted. The footer's model and effort menus (`pickers`, `model_menu`)
group models by provider; a pick applies from the next message on.

[goal.rs](../../crates/ev-view/src/goal.rs) draws the goal line pinned
above the feed: the objective, a `Stand` (`Working`, `Auditing` shown as
"Jev is checking", `Verified`, `Paused`, `Cleared`), "Turn N of M", and
Pause, Resume, Edit, Clear. Edit writes `/goal edit <objective>` into the
box, unless it already holds a draft (`goal_action` in
[session/judging.rs](../../crates/ev-view/src/session/judging.rs)).

`/fork` opens the existing composer at the last recorded message. Its optional
prompt and images go only to the new fork; an empty fork stays idle. The fork
starts as **Fork of &lt;origin title&gt;** and remains an independent sidebar
session. Neutral transcript links mark **Fork created: ...** at the chosen
origin message and **Forked from ...** after the inherited history. The latter
opens the exact origin message. These notes do not enter model context.
Retries preserve the original prompt, images and request identity, while later
draft edits remain unsent. Review comments must be removed before forking.

## Attachments and screenshots

[session/attaching.rs](../../crates/ev-view/src/session/attaching.rs)
handles images for the next message. Cmd-V with an image emits
`EditorEvent::Pasted`, and `attach_pasted` names the images `Screenshot 1`,
`Screenshot 2`, and so on. Dropped files go through `attach_paths`, which
skips non-images with "Only images can be attached". Each image becomes a
`Pending` chip with an `Upload` state:

```mermaid
stateDiagram-v2
    [*] --> Preparing
    Preparing --> Uploading: prepared off the UI thread
    Preparing --> Local: session not created yet
    Local --> Uploading: session exists
    Preparing --> Failed
    Uploading --> Ready
    Uploading --> Failed
    Failed --> Uploading: retry, already prepared
    Failed --> Preparing: retry
```

`images::prepare` in
[images.rs](../../crates/ev-view-document/src/images.rs) runs on the
background executor. It keeps PNG, JPEG, or GIF bytes as they are when the
longest side is at most 2048 px and the file is within the 8 MiB server
limit; otherwise it scales and re-encodes as PNG, picking JPEG instead when
it is at most a third of the PNG's size or the PNG exceeds 8 MiB. Upload
progress updates in steps of 5 percent. On success the prepared thumbnail is
cached under the attachment's reference, so the sent message shows without a
download.

You can mark up an attached image with arrows and rectangles
([annotation.rs](../../crates/ev-view/src/annotation.rs),
[session/annotating.rs](../../crates/ev-view/src/session/annotating.rs)).
A saved markup uploads a new blob and never changes a sent image; Send is
refused until the markup is applied or canceled.

## The draft editor

`composer.edit` (Ctrl-G by default) opens the draft in a full editor below
the feed ([draft_editor.rs](../../crates/ev-view/src/draft_editor.rs)).
`Surface::open` takes a `draft_snapshot` and wraps the `FileEditor` from
`ev-view-editor` (see [documents.md](documents.md)) in a `DraftEditor`. The
split starts at half height and resizes between 20 and 100 percent;
double-clicking the handle resets it. In the `DraftEditor` key context,
Cmd-Enter saves and closes and Cmd-W closes; the file editor's `:w` and
`:q!` work too. Saving calls `Editor::apply_draft` with the snapshot
revision, so if you typed in the box meanwhile it fails with "The composer
changed. Copy your edits before closing; its newer draft was not replaced."

## Questions

When the model asks questions, `sync_question` in
[session/asking.rs](../../crates/ev-view/src/session/asking.rs) creates a
`question::Draft` and, if the box is idle and empty, switches to the answer
form ([question.rs](../../crates/ev-view/src/question.rs)). Otherwise the
feed shows an "Answer in composer" line that enters answer mode on click.

The form shows one question at a time, with its position ("2 of 3").
With the form focused, a letter picks option A, B, and so on, read from
the typed character so it follows your keyboard layout; the left arrow goes
back. A `multiple` question keeps several picks; otherwise the last wins.
The answer field is a separate `Editor` (also `.composer()`), so your
message draft keeps its own buffer; "Message mode" switches back. Enter in
the field moves on and, past the last question, sends `client.answer`. Esc
leaves the field for the options.
[question/context.rs](../../crates/ev-view/src/question/context.rs) adds a
hover or pinned context panel, shared with compact sidebar cards.

## Mentions in a new session

`@` mentions live in the new-session draft
([new_session.rs](../../crates/ev-view/src/new_session.rs)), which wraps an
empty `SessionView` and reuses its composer editor. `Editor::mention_query`
finds an `@query` before the caret, and the picker lists matching
`Reference`s under Projects, "Repositories (copies)", "Folders (copies)",
and "Previous work (closed sessions only)", plus "Choose folder..." (local
servers only) and "Copy Git repository...".

Accepting one calls `Editor::insert_mention`, which writes an
`@kind:label` token and records a `Mention` with an opaque key. The key,
not the text, identifies the reference, and an edit inside the token drops
it. Only one project may organize a session. On submit, `freeze` turns the
mentions into a project id and `VolumeInput`s with unique, filesystem-safe
names. Images pasted before the session exists stay `Local` until it does.

## Dictation

Hold left Option-Space, or click the microphone in the footer, to dictate
(macOS). The key handler in
[session/dictating.rs](../../crates/ev-view/src/session/dictating.rs) reads
the left Option key from the current event's device bits
(`dictation::left_option`), because class-level modifier flags drop them.

[dictation.rs](../../crates/ev-view/src/dictation.rs) calls `ev-voice` in-process.
A lazy audio worker owns AVAudioEngine and pauses it between attempts; it never
records while idle. Provider policy precedes capture; credentials and network
cannot delay first-PCM readiness. Typed updates coalesce into one pending view
wake. `ev dictate --stdio` remains an alternate frontend to the same backend.

In the box, a dictation is one reversible transaction
([editor/dictating.rs](../../crates/ev-view-ui/src/editor/dictating.rs)):
`begin_dictation` keeps the original text, previews replace a provisional
range, `finish_dictation` commits the final text, and `cancel_dictation`
restores the original. While it runs (`Starting`, `Recording`,
`Finishing`) every editor action, Send and slash commands included, is
frozen; Esc, losing focus, or deactivating the window cancels it. On an
error the captured text stays, marked as possibly incomplete.

## Voice and sound

Voice is a spoken conversation the local server attaches to one session
([voice.rs](../../crates/ev-view/src/voice.rs)). One `Voice` entity, held
in the `VoiceHub` global, follows it for the whole window. Start it with
`/voice` or the `app.voice` action (no default key); starting takes
control, because the voice sends input as this viewer. The bar
([voice/bar.rs](../../crates/ev-view/src/voice/bar.rs)) reads Connecting,
Listening, Speaking, Muted, or "Voice stopped", and dictation is refused
while a voice is on. The level meter
([voice/meter.rs](../../crates/ev-view/src/voice/meter.rs)) draws over the
window in a slot the box leaves for it, so level frames redraw neither the
feed nor the sidebar; dictation feeds the same meter.

[sound.rs](../../crates/ev-view/src/sound.rs) plays cues on macOS through
System Sound Services ([sound/macos.rs](../../crates/ev-view/src/sound/macos.rs)):
`Ready`, `Success`, `Attention`, `Error` for raised notifications, and
`DictationStart`/`DictationStop` when the microphone opens and closes. One
cue plays at a time with at most one pending, and the higher-priority cue
wins. `EV_VIEW_SOUNDS=0` turns them off.

## Invariants and pitfalls

- Keep composer state in `SessionView`; `Composer` is rebuilt per render.
- Clear a draft only through `apply_draft` with the revision you sent.
- Check `self.dictation` before acting on editor events.
- Box edits call `panes.box_changed()`, which redraws the session view and
  leaves the feed pane as drawn. Do not redraw the feed per keystroke.
- Composer keys come from the shortcut table under `Editor && Composer`
  ([shortcuts/model.rs](../../crates/ev-view/src/shortcuts/model.rs)); the
  `Editor && !Composer` bindings in `editor::bindings` serve other boxes.
