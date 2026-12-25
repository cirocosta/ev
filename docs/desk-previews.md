# Preview files in Desk

Open a workspace file from [Desk](desk.md#edit-and-preview-files).
Use **Cmd-Shift-V** or choose **Open Preview** in the command palette.

## Pictures

Open a PNG, JPEG, GIF, or WebP file in **Files** to view it. Desk also
shows Markdown images from the session workspace inline in answers.
Click an image to zoom and pan. Choose **Fit** to reset the view or
press Esc to close it.

External and unavailable images show their alt text. An expanded child
session shows alt text for workspace images because its files can belong
to a different machine. Open the child in its own tab to view them.

## Markdown

**Open Preview** opens a companion tab that renders the editor's draft,
including unsaved edits. To see both at once, drag the companion tab to
the edge of the editor's pane.

A visible companion checks the saved file on the server. If the saved
contents change, the preview shows those contents even if the editor
has unsaved edits. If a read fails, the preview keeps its last rendering.
Pod files appear after sync-back.

If Desk says **Update the server to follow file changes**, update the
session's server. You can still open and save the file without the update.

Closing the editor leaves the preview open on the saved file. From the
preview, choose **Open Preview** to return to the editor. If the editor
is closed, it reopens at the top visible line of the preview.

Markdown supports Mermaid, document links and local images. Desk resolves
images relative to the document on the server, within the workspace.
It does not fetch web images.

The Markdown preview hides HTML comments and shows `<details>` expanded,
with `<summary>` as a bold title. It also renders `<br>` and `<img>`;
other HTML tags appear as text.

Oversized documents report **Preview unavailable**. Oversized diagrams
show their source. To adjust the diagram budgets, edit
`preview.max_mermaid_diagrams`, `preview.max_mermaid_bytes`, or
`preview.max_mermaid_marks` in `$EV_HOME/settings.json`
(`~/.ev/settings.json` by default), then close and reopen the preview.
Use Edit for the full text.

## JSON and JSON Lines

For `.json`, `.jsonl`, and `.ndjson`, use **Open Preview** or click
**Preview** to inspect the current draft in the same tab. Expand or
collapse arrays and objects without changing the source. **Edit** returns
to the draft. The preview covers up to 2.5 MiB and 10,000 displayed rows.

## HTML

To render a workspace `.html` or `.htm` file, open it in the editor and
choose **Open Preview** (Cmd-Shift-V). Desk takes a read-only snapshot of
the current editor text, including unsaved edits, and opens it on the
viewing Mac. **Back to source** closes the snapshot and returns to the
editor. Closing the source file also closes its snapshot. This works with
self-contained HTML up to 512 KiB. Inline styles and embedded images
render. Scripts, external resources and page navigation are disabled.
For an interactive or multi-file site, serve it and open its
address in the normal browser tab. Where the native browser is unavailable,
the source stays in the editor.

## CSV and TSV

For `.csv` and `.tsv`, **Open Preview** shows a read-only grid of the
current draft. Use **Earlier columns** and **Later columns** to page
through a wide table. The grid displays literal text and clips long
values and oversized tables. Choose **Open Preview** again to edit the
full text.

The focused grid publishes visible cells to macOS accessibility with
their row and column and the full decoded value. An empty field has an
empty value. Missing fields in short rows have no accessibility element.
