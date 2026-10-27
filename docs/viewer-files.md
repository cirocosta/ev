# Browse and edit files

Cmd-E or `/files` opens the workspace file browser. Cmd-P opens the file picker.
Choose a file to inspect it without leaving the session.

While a file is visible, its session tab shows a fading session-title fragment,
a file icon, and the filename. A dot marks unsaved edits. Right-click the tab to
copy the absolute path on the file's machine; copying is unavailable if the
origin directory is unknown. The tooltip shows the file's location.

Cmd-W or the tab's close button closes the file before closing the session tab.
Unsaved edits require a decision: save, discard, or cancel. Closing a clean file
returns to the conversation.

See [File read activity and editor changes](viewer-activity.md#file-read-activity-and-editor-changes)
for blue filename read counts and Git HEAD-based editor markers.

## Edit with the keyboard

Press `i` to insert text and Escape to return to normal mode. Use Cmd-S or `:w`
to save. The editor also supports `:q`, `:wq`, and `:q!`.

Select text with `v`, whole lines with `V`, or a rectangular block with Ctrl-V.
These commands act on a Vim visual selection:

| Command | Action                                                  |
| ------- | ------------------------------------------------------- |
| `s`     | Replace the selection and enter Insert mode, like `c`   |
| `u`     | Lowercase the selection                                 |
| `U`     | Uppercase the selection                                 |
| `gq`    | Reflow the complete touched lines to 80 logical columns |

Reflow preserves blank lines and indentation, treats indentation changes as
paragraph boundaries, and does not split long words. It is plain-text reflow,
not a Markdown-aware formatter. Case conversion and reflow each form one undo
step. Outside visual mode, `u` undoes; Ctrl-R redoes.

The same commands work in the larger composer editor opened with Ctrl-G.
Cmd-S saves its draft back to the message box; Cmd-Enter saves and closes it.
Neither action submits the prompt. Review the message box before sending.

## Preview Markdown

Cmd-Shift-V switches between Preview and Edit for a Markdown file. Preview uses
compact sans-serif prose, serif headings, and a centered reading column. Tables
and diagrams have a wider measure; nested tables stay within their list or quote,
with horizontal scrolling when needed. Code fences retain syntax colors and show
their language above the source. Conversation typography is unchanged.

Preview supports native Markdown tables and a restricted subset of closed HTML
tables: rectangular tables with a header row, optional table-section wrappers,
inline emphasis, line breaks, and preformatted code. Bold and italic can combine
with monospace. General HTML, nested tables, merged cells, HTML links, and images
inside HTML cells are not supported; unsupported markup is not executed.

Images preserve their aspect ratio and are not enlarged beyond their natural
size. Numeric HTML width and height attributes act as additional size bounds.
Images fit the available reading column and a 420px height cap. Relative images
use the file's originating session or skill directory, including remote files;
existing path, network, byte, and image-count protections still apply.

## Save and recover

Saving changes the file on the session's machine. The viewer can require you to
take control and wait until the session is idle before saving. If the file changed
elsewhere, resolve the reported conflict rather than assuming the draft replaced
it. A draft can stay open after a failed save. Recovery feedback offers reload
and file-origin control actions when needed, rather than a permanent toolbar.

Save or explicitly discard an unsaved draft before opening another file or closing
its surface. If you type while a save is in progress, newer edits can remain
unsaved after that save completes; check the editor's status.
