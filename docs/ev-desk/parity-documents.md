# Parity: documents

Markdown, diagrams and pictures, links, the file preview with its
limits and image sources, and the file editor. How to read the columns
is in [Parity](parity.md). Paths are relative to `crates/`.

What exists: the Markdown to blocks step in `ev-live/src/row/markdown.rs`
(blocks, spans, tables, code, images as alt text, a `Diagram` block for a
closed `mermaid` fence), and in `ev-desk` the painters of the feed:
diagrams and SVG pictures on panels with a source switch, tiles in the
theme on screen, and alt text for images. No file is loaded or saved and
there is no file preview. The text field in `ev-ui` is a plain editor with
no Vim grammar. `ev-edit` holds the file editor (a rope buffer, the Vim
grammar, find, tree-sitter colors, the save and close rules) and a
read-only source preview; nothing hosts them yet, so rows that need the
application stay `Missing`.

## What Markdown shows

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Paragraphs, headings, lists, block quotes and rules draw as text blocks | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`ev-live/src/row/markdown.rs`) | data: `ev-live/tests/markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | Nested lists and quotes carry a level |
| Bold, italic, strikethrough and inline code draw as styled text | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`SpanStyle`) | data: same test | None | |
| Tables draw sized to the column, with links in cells | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`BlockKind::TableRow`) | data: same test | None | One row per table row; alignment kept |
| Fenced code draws as a code block; known languages are highlighted in the file preview | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`BlockKind::Code`) | data: `markdown.rs` `a_long_code_block_is_rows_of_at_most_40_lines` | None | `ev_edit::highlight::highlight_block` colors a block; no painter calls it yet |
| A closed `mermaid` fence draws as a diagram | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-desk/src/feed/paint/visual.rs`, `pictures.rs`) | `ev-desk/tests/paint.rs` `a_mermaid_diagram_guesses_a_height_then_draws_tiles_in_the_current_theme`; interaction: `ev-desk/tests/visuals.rs` `a_diagram_is_laid_out_on_a_worker_drawn_in_tiles_and_redrawn_in_the_other_theme` | None | In a feed answer. The layout runs on the image store's workers; the drawing is tiles of `ev_raster::diagram` |
| A closed `svg` fence draws as a picture | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-desk/src/feed/paint/visual.rs`) | `ev-desk/tests/paint.rs` `an_svg_fence_is_a_picture_with_its_label_and_a_source_switch` | None | The data plane keeps an `svg` fence as code: a fence of one row (up to 40 lines) is a picture here, a longer one stays code |
| YAML front matter at the top of a file shows as a metadata block (preview only) | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| `![alt](source)` shows the image in the file preview and its alt text in a feed message | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-desk/src/feed/paint/text.rs` `image`) | `ev-desk/tests/paint.rs` `an_image_in_an_answer_shows_its_alt_text_and_never_fetches_its_source` | None | In a feed message: the alt text only, the source is neither shown nor fetched; the file preview does not exist |
| A diagram or picture sits on a panel with a label (`mermaid` or `svg`) and a Source switch; Diagram switches back | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`visual.rs`, `feed/view/pictures.rs` `toggle_source`) | `ev-desk/tests/paint.rs` `the_source_switch_shows_the_fence_text_and_diagram_brings_the_drawing_back` | None | The switch reads Source, then Diagram for both kinds |
| A click on a diagram expands it over the window; Esc or a click outside closes it | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Missing | None | None | |
| A picture shows at most 600 points tall | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev_raster::svg::display_size`) | `ev-desk/tests/paint.rs` `an_svg_fence_is_a_picture_with_its_label_and_a_source_switch` | None |  |
| While an answer streams, a `mermaid` or `svg` fence stays a code block until its closing fence arrives | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`ev-live/src/row/stream.rs`) | data: `ev-live/src/row/stream.rs` `a_closed_or_long_fence_is_left_to_the_parser` | None | `svg` has no special case |
| A Mermaid fence that does not parse shows its source with the reason | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`visual.rs`) | `ev-desk/tests/paint.rs` `a_diagram_that_does_not_parse_shows_its_source_with_the_reason_under_it`, `an_svg_that_cannot_be_drawn_shows_its_source_and_the_reason` | None | The reason reads `mermaid: <error>` or `svg: <reason>` |
| A diagram wider than the column is scaled down to no less than 75 percent, and past that it scrolls sideways | [Diagrams](../diagrams.md) | Implemented (`visual.rs`) | `ev-desk/tests/paint.rs` `a_wide_diagram_scales_to_three_quarters_then_scrolls_sideways` | None | Differs: two arrows in the panel's header scroll it (`Hit::Pan`); there is no wheel or drag scroll yet |
| A theme switch draws diagrams again in the new colors, and the old tiles stay until the new ones are ready | [Diagrams](../diagrams.md) | Implemented (`ev-desk/src/app.rs` `set_dark`, `pictures.rs`) | interaction: `ev-desk/tests/visuals.rs` `a_diagram_is_laid_out_on_a_worker_drawn_in_tiles_and_redrawn_in_the_other_theme` | None | - |
| The Markdown of a plan document and a README renders through the same code as an answer | [Documents](../ev-view/documents.md) | Missing | None | None | Only the answer path exists |

## Links

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A link carries its text and destination in the span | [Documents: Links](../ev-view/documents.md#links) | Model only (`Span.link`) | data: `markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | |
| The pointer is a pointing hand over a link and only there | [Documents: Links](../ev-view/documents.md#links) | In progress | toolkit: `ev-ui/tests/surface_view.rs` `the_cursor_is_the_pointing_hand_over_a_link_hit_and_only_there` | None | The surface reports link hits |
| `http:`, `https:` and `mailto:` links open in the browser or mail app | [Documents: Links](../ev-view/documents.md#links) | Implemented (`ev-desk/src/feed_ops.rs` `follow_link`) | interaction: `ev-desk/tests/links.rs` `only_web_and_mail_links_reach_the_system_and_a_bare_path_is_a_file` | None | In a feed message; the file preview does not exist |
| `#heading` in a file preview scrolls to that heading | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |
| A path with no scheme in a feed message opens that file of the session's workspace; a Markdown file opens as a preview | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | The click reaches `Desk::open_file(path, line)` (`ev-desk/tests/links.rs` `a_file_link_opens_the_file_action_which_says_file_tabs_are_not_built`), which says in the status bar that file tabs are not built |
| `ev:ref/...` in a feed message scrolls to the shell run the agent cites | [Documents: Links](../ev-view/documents.md#links) | Implemented (`ev-desk/src/feed_ops.rs`, `feed/view/finding.rs` `frame_reveal`) | interaction: `ev-desk/tests/links.rs` `a_shell_ref_scrolls_to_the_row_of_its_call_and_an_unresolved_one_does_nothing` | None | Uses the server's marks (`LinkTarget::Shell`); a reference with no mark opens nothing |
| Hovering an `ev:ref/...` link shows the command | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None |  |
| Other schemes (`file:`, `javascript:`) are never handed to the OS; the link text still shows | [Documents: Links](../ev-view/documents.md#links) | Implemented (`ev-desk/src/feed_ops.rs` `scheme_of`) | interaction: `ev-desk/tests/links.rs` `only_web_and_mail_links_reach_the_system_and_a_bare_path_is_a_file`; unit: `feed_ops.rs` `a_scheme_is_the_word_before_the_first_colon_and_only_then` | None | - |
| In a file preview only web, mail and `#heading` links respond | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None | |

## The file preview

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The preview is a read-only rendering of the editor's text, unsaved edits included, for `.md` and `.markdown` only | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | interaction: `ev-edit/tests/widget.rs` `a_preview_shows_source_and_changes_nothing` | None | A read-only source preview exists (`Preview`); Markdown rendering needs the feed's block model |
| A Markdown file opens as a preview from a link and in the editor any other way | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| A document the preview cannot draw cheaply shows `Preview unavailable: <reason>. Use Edit.` | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | unit: `ev-edit/src/preview.rs` `the_messages_are_the_products` | None | `markdown_unavailable` makes the text; nothing shows it |
| Limits: 256 KiB, 4000 lines, 32 levels of nesting | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`ev-edit/src/preview.rs`) | unit: `ev-edit/src/preview.rs` `markdown_limits` | None | `markdown_preflight` checks; the application shows the message |
| Limits: 50 Mermaid diagrams, each at most 16 KiB and 768 structural marks | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| Limits: a list of 128 items; a table of 128 rows and 16 columns; one other block of 16 KiB; 8 images loaded | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | The model cuts a block at 40 lines, a different rule |
| A diagram over its byte or mark limit shows its source; the rest of the document stays | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| Diagram source views show at most 8 KiB and 128 lines with an excerpt notice; Edit gives the full source | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |
| `preview.max_mermaid_diagrams`, `max_mermaid_bytes` and `max_mermaid_marks` in `$EV_HOME/settings.json` override the limits; zero count refuses Mermaid documents; values are read each time a preview is created | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | The path is known (`Paths::settings`); nothing reads the file |
| Invalid preview settings show a preview error | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Missing | None | None | |

## Image sources

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A relative source resolves against the document's folder (`../images/a.png` from `docs/help/readme.md` reads `docs/images/a.png`) | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| Percent-encoding is decoded once; a query or fragment is ignored | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| The request goes to the server and session that supplied the document, or to the same skill | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| A source starting with `/` fails with `Image paths must be document-relative` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| A source climbing above the workspace root fails with `Image escapes the document root` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| A backslash, a colon in a path, a control character or a leading `//` fails with `Invalid image path` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| `file:`, `data:` or another scheme, or a URL with a user name or password, fails with `Only HTTP(S) and document-relative images are supported` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| An `http` or `https` image downloads from the viewer's machine as soon as the preview draws | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | The host sees your address; keep the old warning |
| The downloader resolves the host first and refuses any non-public address (loopback, private, link-local) | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| It follows at most 5 redirects, checks each, uses no proxy, and gives up after 15 seconds | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| One image is at most 8 MiB; 32 MiB of decoded images are kept per document; server-side formats are PNG, JPEG, GIF, WebP | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |

## The file editor

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The editor opens in NORMAL mode; `i` types; Esc returns | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `it_opens_in_normal_mode_and_i_types_and_escape_returns` | None |  |
| The footer shows the mode, `Ln 12, Col 4`, and `Modified` when the text differs from the saved file | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Implemented (`ev-edit/src/editor.rs`) | interaction: `ev-edit/tests/widget.rs` `typing_rebuilds_one_line` | None | The application hosts the widget |
| Lines changed since Git `HEAD` are marked beside the line numbers | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Implemented (`ev-edit/src/changes.rs`) | unit: `ev-edit/src/changes.rs` `added_modified_and_deleted_lines` | None | The application gives the editor the HEAD text |
| A file opens from Cmd-P, from Cmd-E or `/files`, from a file link in an answer, or from Edit in Changes | [Documents: Open a file](../ev-view/documents.md#open-a-file) | Missing | None | None | |
| One file is open per session; with unsaved edits another is refused: `Save or explicitly discard the open draft before opening another file` | [Documents: Open a file](../ev-view/documents.md#open-a-file) | Missing | None | None | |
| `i` `a` `I` `A` `o` `O` enter INSERT mode at the usual positions | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `insert_commands_enter_at_the_usual_places` | None |  |
| `h` `j` `k` `l`, `w` `b` `e`, `0` `^` `$`, `gg` `G` move; a count such as `5j` repeats | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `motions_take_counts` | None |  |
| `d` `c` `y` with a motion, and `dd` `cc` `yy`, delete, change, yank | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `operators_with_motions_and_doubled` | None |  |
| `x` `s` `D` `C` `S` `J` `r` are single-key edits | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `single_key_edits` | None |  |
| `p` and `P` paste from the system clipboard, where yanked and deleted text goes | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `linewise_yanks_paste_below_and_above` | None | A linewise yank pastes a line, as Vim does; the old editor split the line. `p` reads the clipboard as of the last copy or paste shortcut |
| `v`, `V` and Ctrl-V enter VISUAL, VISUAL LINE and VISUAL BLOCK | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `visual_block_selects_columns_and_c_repeats_on_every_row` | None |  |
| `u` undoes and Ctrl-R redoes | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `undo_and_redo_are_one_step_per_command_and_per_insert_block` | None | History keeps 1000 steps, the old editor 100 |
| `/` searches; `n` and `N` go to the next and previous match | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/find.rs`) | unit: `ev-edit/tests/vim.rs` `search_prompt_previews_cancels_and_steps` | None | Cmd-F opens a find bar too |
| `kj` typed within 200 ms in INSERT mode returns to NORMAL like Esc | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `kj_within_200_ms_leaves_insert_mode` | None |  |
| Arrows, Alt, Cmd move by character, word, line end, document end; Shift selects (not with Cmd-Up and Cmd-Down) | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `arrows_move_in_every_mode_and_shift_selects` | None | Alt-Right moves to the end of the word |
| Cmd-C, Cmd-X, Cmd-V, Cmd-A, Cmd-Z copy, cut, paste, select all, undo | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `clipboard_shortcuts_copy_cut_paste_and_select_all` | None |  |
| Cmd-S or `:w` saves | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-edit/tests/widget.rs` `save_close_and_the_events_the_application_gets` | None | The editor emits a save request; the application writes |
| `:q` closes, refused with unsaved edits; `:wq` or `:x` saves and closes | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `ex_commands_ask_the_application` | None | The application closes on the Close event |
| `:q!` and "Discard draft" drop unsaved edits and nothing keeps a copy | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-edit/tests/widget.rs` `save_close_and_the_events_the_application_gets` | None | Nothing keeps a copy |
| A save sends the whole text with the version loaded; the server rejects it if the file changed on disk | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-edit/tests/widget.rs` `save_close_and_the_events_the_application_gets` | None | The server's version check needs the file request |
| After a failed save the draft stays; a changed or unknown outcome offers "Copy draft" and "Reload from disk" | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | unit: `ev-edit/src/session.rs` `a_failed_save_keeps_the_draft_and_names_what_to_do` | None | The notice and buttons are drawn by the editor |
| When another client controls the session the save offers "Take control to save" | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | unit: `ev-edit/src/session.rs` `a_failed_save_keeps_the_draft_and_names_what_to_do` | None | The application claims control on the TakeControl event |
| Closing with unsaved edits offers Save, Discard draft, Cancel | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-edit/tests/widget.rs` `closing_with_edits_asks_and_a_failed_save_keeps_the_draft` | None | The draft editor's words (Keep Editing, Discard Changes, Save and Close) are `DRAFT_WORDS` |
| The editor accepts UTF-8 text files of at most 1 MiB; binary and larger files do not open | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/preview.rs`) | unit: `ev-edit/src/preview.rs` `files_are_classified_by_name_and_bytes` | None | `classify` decides; the application refuses to open. The buffer itself edits 50 MiB |
