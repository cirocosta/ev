# Parity: documents

Markdown, diagrams and pictures, links, the file preview with its
limits and image sources, and the file editor. How to read the columns
is in [Parity](parity.md). Paths are relative to `crates/`.

What exists: the Markdown to blocks step in `ev-live/src/row/markdown.rs`
(blocks, spans, tables, code, images as alt text, a `Diagram` block for a
closed `mermaid` fence), and in `ev-desk` the painters of the feed:
frameless diagrams with quiet headers, SVG pictures on panels with a
source switch, tiles in the theme on screen, and alt text for images. A
file opens in a tab and is
loaded and saved through the data plane. The text field in `ev-ui` is a plain editor with
no Vim grammar. `ev-edit` holds the file editor (a rope buffer, the Vim
grammar, find, tree-sitter colors, the save and close rules) and a
read-only source preview. The file editor is hosted in file tabs.
Markdown previews (`ev-desk/src/md_preview.rs`) use the data plane's
Markdown document (`ev-live/src/row/document.rs`), derived on the hub's
runtime and drawn with the feed's surface and painter. The in-tab
preview draws the editor's text. A visible companion also checks the saved
file through its session and can keep following after the editor closes.
A ready Mermaid canvas
in this file preview expands independently over the window, and pans,
zooms and shows its quiet header like a feed diagram; feed diagrams
and SVG pictures keep their existing inline behavior.

## What Markdown shows

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| Paragraphs, headings, lists, block quotes and rules draw as text blocks | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-live/src/row/markdown.rs` model; `ev-desk/src/feed/paint/text.rs` painter) | data: `ev-live/tests/markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | Nested lists and quotes carry a level. The feed draws them, in an answer and in a file preview |
| Bold, italic, strikethrough and inline code draw as styled text | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`SpanStyle`; `feed/paint/text.rs` draws the runs and the inline-code fill) | data: same test | None | |
| Tables draw sized to the column, with links in cells | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`BlockKind::TableRow`; `feed/paint/table.rs` sizes and draws the cells) | data: same test | None | One row per table row; alignment kept. Exact scrolling and visual parity are not checked |
| Fenced code draws as a code block; known languages are highlighted in the file preview | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`BlockKind::Code`, `md_preview/adopt.rs`) | `a_fence_edit_recolors_its_unchanged_continuation`, `a_split_preview_fence_has_one_width_and_square_joins` | Native light at 640x600 and dark at 780x700 | Long fences use one continuous reading-width backdrop and retain independent rows for scrolling. Known fences use the editor's palette. Unknown languages and code outside the 128 KiB syntax budget draw in one color. Native checks covered scrolling past the join, a readable Find match, an unsaved edit and Undo |
| A closed `mermaid` fence draws as a diagram | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-desk/src/feed/paint/visual.rs`, `pictures.rs`) | `ev-desk/tests/paint.rs` `a_mermaid_diagram_guesses_a_height_then_draws_tiles_in_the_current_theme`; interaction: `ev-desk/tests/visuals.rs` `a_diagram_is_laid_out_on_a_worker_drawn_in_tiles_and_redrawn_in_the_other_theme` | None | In a feed answer. The layout runs on the image store's workers; the drawing is tiles of `ev_raster::diagram` |
| A closed `svg` fence draws as a picture | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-desk/src/feed/paint/visual.rs`) | `ev-desk/tests/paint.rs` `an_svg_fence_is_a_picture_with_its_label_and_a_source_switch` | None | The data plane keeps an `svg` fence as code: a fence of one row (up to 40 lines) is a picture here, a longer one stays code |
| YAML front matter at the top of a file shows as a metadata block (preview only) | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev-live/src/row/document.rs` `fields`; `ev-desk/src/md_preview.rs` `PreviewPrepare`) | interaction: `ev-desk/tests/desk/md_preview.rs` `front_matter_is_a_block_of_fields_before_the_text`, `the_previews_own_rows_are_as_tall_as_their_estimate`; unit: `document.rs` `front_matter_is_fields_and_the_body_is_the_feeds_rows`, `a_front_matter_that_is_not_fields_shows_as_yaml_source`; regression: `ev-live/tests/live/document_preview_regressions.rs` `malformed_front_matter_keeps_fences_and_links_as_literal_yaml`, `malformed_front_matter_source_is_bounded_without_losing_the_body` | `312-preview-front-matter-light`, `314-preview-front-matter-dark` | Decided difference: a row per top-level key, its key in `label` `text_3`, its value in `ui` `text`, one line cut to the column, no box (the old viewer: a bordered panel with a YAML parser and a Properties/Source switch). A nested value's lines are joined with `, `; a front matter that is not `key: value` lines shows as literal `yaml` code rows, bounded to 8 KiB with an excerpt notice. Embedded fences and links stay inert |
| `![alt](source)` shows the image in the file preview and its alt text in a feed message | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented for workspace-relative raster images (`md_preview/images.rs`) | `a_workspace_image_retries_from_the_presented_row`, `a_revised_and_reopened_preview_retires_held_images`, `an_image_in_an_answer_shows_its_alt_text_and_never_fetches_its_source` | Native dark at 780x700 and light at 640x600 | Preview requests go to the file tab's original machine and session. Editing cancels reads for removed assets. Closing cancels remaining reads. Native checks covered a missing sibling image recovered in place, an unsaved edit and Undo |
| A ready diagram has no frame; its `mermaid` label and Fit, Source and Expand show only on hover or keyboard focus, in reserved space. A picture sits on a panel with its `svg` label and a Source switch; Diagram switches back | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`visual.rs`, `diagram/pose.rs` `declare_headers`, `feed/view/pictures.rs` `toggle_source`) | `ev-desk/tests/paint.rs` `ready_feed_mermaid_chrome_is_quiet_and_keeps_controls_separate`, `a_ready_preview_diagram_is_as_quiet_as_the_feeds`, `the_source_switch_shows_the_fence_text_and_diagram_brings_the_drawing_back`; `feed_pan.rs` `diagram_header_shows_on_hover_or_keyboard_focus_without_rebuilding_the_row`; `md_preview_pose.rs` `preview_diagram_header_shows_on_hover_or_keyboard_focus` | `inline_mermaid_capture` hover captures | The switch reads Source, then Diagram for both kinds |
| A click on a diagram expands it over the window; Esc or a click outside closes it | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | In progress (`md_preview/expanded.rs`, `expand_ops.rs`) | interaction: `ev-desk/tests/desk/md_preview_expand.rs`: `ready_canvas_opens_on_primary_down_and_escape_returns_to_preview`, `modal_focus_and_dismissal_return_to_the_surviving_preview`, `modal_paint_float_covers_the_underlying_find_float`, `renderer_without_a_store_keeps_a_static_dismissible_modal_without_tile_loads` | screenshot read: `353-preview-expanded-light`, `354-preview-expanded-dark` (synthetic, 640x800 at scale 2; no old capture) | Native appearance checked in both themes at 640x800; complete five-node scene and two ready tiles fit without clipping. Ready Mermaid in file previews only; primary Down, independent fit without upscaling, 72% scrim, panel/padding 64/16. Source/Pan, pending/failed/source/fallback and SVG stay separate. Feed expansion remains missing |
| A picture shows at most 600 points tall | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`ev_raster::svg::display_size`) | `ev-desk/tests/paint.rs` `an_svg_fence_is_a_picture_with_its_label_and_a_source_switch` | None |  |
| While an answer streams, a `mermaid` or `svg` fence stays a code block until its closing fence arrives | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Model only (`ev-live/src/row/stream.rs`) | data: `ev-live/src/row/stream.rs` `a_closed_or_long_fence_is_left_to_the_parser` | None | `svg` has no special case |
| A Mermaid fence that does not parse shows its source with the reason | [Documents: What Markdown shows](../ev-view/documents.md#what-markdown-shows) | Implemented (`visual.rs`) | `ev-desk/tests/paint.rs` `a_diagram_that_does_not_parse_shows_its_source_with_the_reason_under_it`, `an_svg_that_cannot_be_drawn_shows_its_source_and_the_reason` | None | The reason reads `mermaid: <error>` or `svg: <reason>` |
| A diagram wider than its viewport is scaled down to no less than 75 percent, and past that it scrolls sideways | [Diagrams](../diagrams.md) | Implemented (`visual.rs`, `diagram/pose.rs`, `feed_pan_ops.rs`) | `ev-desk/tests/paint.rs` `a_wide_diagram_scales_to_three_quarters_then_scrolls_sideways`; `feed_pan.rs`; `md_preview_pose.rs` `preview_pinch_and_sideways_wheel_move_retained_tiles_and_fit_restores`; keyboard: `feed_pan.rs` `arrows_pan_a_wide_diagram_only_while_its_header_has_focus_and_it_can_move`, `md_preview_pose.rs` `preview_arrows_pan_a_wide_diagram_only_while_its_header_has_focus_and_it_can_move`, `feed_expand.rs` `expanded_modal_arrows_pan_a_zoomed_picture_and_home_fits` | None | Sideways scroll and pinch on the drawing pan and zoom it in the feed and the file preview; there are no arrow buttons. While a header action has keyboard focus, unmodified arrows pan the drawing by 240 points and are taken only when it moves (`feed_pan_ops.rs` `diagram_key_input`); in the expanded view arrows pan and Home fits |
| A theme switch draws diagrams again in the new colors, and the old tiles stay until the new ones are ready | [Diagrams](../diagrams.md) | Implemented (`ev-desk/src/app.rs` `set_dark`, `pictures.rs`) | interaction: `ev-desk/tests/visuals.rs` `a_diagram_is_laid_out_on_a_worker_drawn_in_tiles_and_redrawn_in_the_other_theme` | None | - |
| The Markdown of a plan document and a README renders through the same code as an answer | [Documents](../ev-view/documents.md) | Implemented (`ev-live/src/row/document.rs` uses `row::markdown::parse`; `ev-desk/src/md_preview.rs` shows the rows with `FeedPrepare`) | interaction: `ev-desk/tests/desk/md_preview.rs` `toggle_file_preview_renders_the_editors_text_with_the_feeds_rows`, `inline_visuals_use_the_preview_pane_instead_of_the_prose_column` | `310-preview-readme-light`, `311-preview-readme-dark` | Prose and source stay in the reading column; inline Mermaid and SVG pictures use the pane width with a small gutter. |

## Links

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A link carries its text and destination in the span | [Documents: Links](../ev-view/documents.md#links) | Implemented (`Span.link`; `feed/paint/text.rs` styles it and `feed_ops.rs` `follow_link` follows it) | data: `markdown.rs` `blocks_and_spans_of_a_table_of_inputs` | None | |
| The pointer is a pointing hand over a link and only there | [Documents: Links](../ev-view/documents.md#links) | In progress | toolkit: `ev-ui/tests/surface_view.rs` `the_cursor_is_the_pointing_hand_over_a_link_hit_and_only_there` | None | The surface reports link hits |
| `http:`, `https:` and `mailto:` links open in the browser or mail app | [Documents: Links](../ev-view/documents.md#links) | Implemented in the feed and Markdown preview | `only_web_and_mail_links_reach_the_system_and_a_bare_path_is_a_file`, `a_heading_link_scrolls_and_web_and_mail_links_go_to_the_host` | None | Both views hand web and mail links to the host |
| `#heading` in a file preview scrolls to that heading | [Documents: Links](../ev-view/documents.md#links) | Implemented (`md_preview_ops.rs`) | `a_heading_link_scrolls_and_web_and_mail_links_go_to_the_host` | None | The preview reveals the heading in its own viewport |
| A path with no scheme in a feed message opens that file of the session's workspace; a Markdown file opens as a preview | [Documents: Links](../ev-view/documents.md#links) | Implemented (`feed_ops.rs` `open_file_as`) | interaction: `ev-desk/tests/links.rs` `a_file_link_opens_the_file_in_a_tab`; `ev-desk/tests/desk/md_preview.rs` `a_markdown_file_opens_as_a_preview_from_a_link_and_in_the_editor_otherwise` | None | A file link opens the file in a tab, at the line of a `#L12` fragment; a Markdown file shows as its preview with that line's block at the top |
| `ev:ref/...` in a feed message scrolls to the shell run the agent cites | [Documents: Links](../ev-view/documents.md#links) | Implemented (`ev-desk/src/feed_ops.rs`, `feed/view/finding.rs` `frame_reveal`) | interaction: `ev-desk/tests/links.rs` `a_shell_ref_scrolls_to_the_row_of_its_call_and_an_unresolved_one_does_nothing` | None | Uses the server's marks (`LinkTarget::Shell`); a reference with no mark opens nothing |
| Hovering an `ev:ref/...` link shows the command | [Documents: Links](../ev-view/documents.md#links) | Missing | None | None |  |
| Other schemes (`file:`, `javascript:`) are never handed to the OS; the link text still shows | [Documents: Links](../ev-view/documents.md#links) | Implemented (`ev-desk/src/feed_ops.rs` `scheme_of`) | interaction: `ev-desk/tests/links.rs` `only_web_and_mail_links_reach_the_system_and_a_bare_path_is_a_file`; unit: `feed_ops.rs` `a_scheme_is_the_word_before_the_first_colon_and_only_then` | None | - |
| In a file preview only web, mail and `#heading` links respond | [Documents: Links](../ev-view/documents.md#links) | Implemented (`md_preview_ops.rs`) | `a_heading_link_scrolls_and_web_and_mail_links_go_to_the_host` | None | Other destinations remain readable as text |

## The file preview

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The in-tab preview is a read-only rendering of the editor's text, unsaved edits included, for `.md` and `.markdown` only | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Edit, Split and Preview (`file_tabs.rs`, `md_preview_ops.rs`) | `split_previews_real_unsaved_edits_and_routes_find_by_surface`, `switching_keeps_the_reader_near_the_same_line`, `a_markdown_preview_rests_shown_and_hidden` | Native light 640x600 stacked and dark 1200x760 side by side | Split shows the same unsaved buffer in both views. Scroll positions are independent. Find follows focus. Cmd-Shift-V toggles Edit and Preview, and leaves Split for Edit |
| A visible Markdown companion follows saved changes without reloading the editor | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`md_preview_disk.rs`) | `a_visible_preview_follows_saved_writes_before_the_writer_exits`, `a_moved_route_keeps_painted_rows_and_rejects_its_pending_build`, `an_editor_load_and_save_fence_older_disk_observations` | None | Keeps the editor draft and save version, and keeps the last rendering on a read failure. Hidden companions stop checking |
| A Markdown file opens as a preview from a link and in the editor any other way | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`ev-desk/src/file_tabs.rs` `open_workspace_file_as`) | interaction: `ev-desk/tests/desk/md_preview.rs` `a_markdown_file_opens_as_a_preview_from_a_link_and_in_the_editor_otherwise` | None | Reopening an existing file in Split keeps both views. A link with a line goes to that line |
| A document the preview cannot draw cheaply shows `Preview unavailable: <reason>. Use Edit.` | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`md_preview_ops.rs` `page`) | interaction: `ev-desk/tests/desk/md_preview_limits.rs` `a_preview_refusal_offers_edit_and_preserves_the_draft` | `351-preview-refused-narrow-light` | Edit returns to the complete draft |
| Document size, lines, and nesting | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | 2.5 MiB, 40,000 lines, 32 levels (`ev-live/src/row/document/limits.rs`) | unit: `ev-live/src/row/document/limits/tests.rs` `document_limits_precede_parsing_and_do_not_skip_large_metadata`; integration: `md_preview_limits.rs` `front_matter_is_not_document_nesting_with_a_bom_or_crlf` | None | Checked on the derivation worker before parsing; front matter does not count as nesting |
| Mermaid budgets | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | 500 diagrams, each at most 16 KiB and 768 structural marks by default (`ev-live/src/row/document/limits.rs`) | `md_preview_limits.rs` `oversized_containers_are_refused_before_the_feed_splits_them`, `a_large_diagram_keeps_bounded_source_and_the_following_paragraph`, `a_diagram_fallback_and_accepted_neighbor_are_painted` | `352-preview-source-fallback-narrow-dark` | Count refuses the document; bytes or marks fall back to source |
| Container, row, and image budgets | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Lists and tables allow 1,280 items or body rows; tables allow 16 columns. Lists, tables, and quotes allow 160 KiB; individual rows retain a 16 KiB budget. Eight workspace raster paths may load | `dense_lists_and_tables_paint_without_splitting_the_source`, `oversized_containers_are_refused_before_the_feed_splits_them`, `containers_keep_nested_totals_and_code_excludes_its_closing_newline`, `a_workspace_image_retries_from_the_presented_row` | None | Container limits apply before row splitting; PR conversations retain their tighter prose budgets |
| A diagram over its byte or mark limit shows its source; the rest of the document stays | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`ev-live/src/row/document.rs`) | `md_preview_limits.rs` `a_large_diagram_keeps_bounded_source_and_the_following_paragraph`, `a_diagram_fallback_and_accepted_neighbor_are_painted` | `352-preview-source-fallback-narrow-dark` | Bounded code rows with the reason under them; an oversized diagram never reaches the raster worker |
| Diagram source views show at most 8 KiB and 128 lines with an excerpt notice; Edit gives the full source | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`document.rs`, `feed/paint/visual.rs`) | `md_preview_limits.rs` `an_accepted_diagrams_source_switch_also_bounds_the_excerpt`; unit: `document/limits/tests.rs` `diagram_excerpts_keep_unicode_whole_and_at_most_128_lines` | None | The bound applies to source fallback and the Source switch of an accepted diagram |
| `preview.max_mermaid_diagrams`, `max_mermaid_bytes` and `max_mermaid_marks` in `$EV_HOME/settings.json` override the limits; zero count refuses Mermaid documents; values are read each time a preview is created | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`settings/store.rs` `preview_limits`, `md_preview/adopt.rs` `sync`) | `md_preview_settings.rs` `preview_settings_keep_partial_defaults_and_reject_invalid_values`, `zero_count_refuses_and_a_new_preview_reloads_settings` | None | Read once on the derivation worker per preview; absent fields keep the defaults; zero bytes or marks uses source fallback |
| Invalid preview settings show a preview error | [Documents: The file preview](../ev-view/documents.md#the-file-preview) | Implemented (`settings/store.rs` `preview_limits`) | `md_preview_settings.rs` `invalid_settings_are_a_preview_error` | None | Other server-owned settings do not affect decoding the preview policy |

The preview fills its row index on a worker and adopts it after layout,
when the actual preview area and reader state are known. The fixed-view
64/20,000-paragraph regressions in `md_preview_install_work.rs` cover initial
acceptance and broad replacement. `md_preview_adoption.rs` covers queued
sidebar and geometry changes, reader state, anchor/chunk retention and
full-index worker retirement. It also holds a pending preview across a
file reload that reuses the buffer revision number. In native dark Split
at 1200x760, a conflicting save kept the modified draft visible on both
sides. Confirming Reload from disk refreshed both sides and cleared the
modified indicator. Teardown also closes the Inbox before the
Hub shuts down (`md_preview_inbox_drop.rs`): queued answers transfer to a
worker, and later producers release rejected payloads themselves. Posts
that observe the closed Inbox do not wake it; an admitted post can race
close and send a harmless platform wake. Surface and whole-view retirement
share the existing 256-item in-flight cap and caller-drop overload fallback.

Search translates the visible piece position into feed-row coordinates before
choosing its first match; reveals keep their shared stable IDs. The regressions
in `md_preview_search_frontmatter.rs` cover multiple metadata fields, own
fallback notices, scrolled starts, next/previous reveals and active highlights.

Preview clicks require the presented row's ID to remain at its index.
`md_preview_presented_input.rs` holds a press across one adoption frame and
releases before repaint, covering removed/moved links and diagram Source.

An overtaken build can advance the visible preview within the same file
load. The queued build must still match the preview's geometry and reader
state. Empty or refused drafts and new raster reads require the current
revision. The Split input test holds four consecutive builds through more
typing, verifies each captured paragraph paints, and checks the final edit.
In native light Split at 640x600, Find highlighted an unsaved addition in
the preview, then reported no match after Undo in the editor.
When editing in Split, a preview at the top shows text inserted before its
first row. In the same narrow window, Undo at the top of the editor kept
the scrolled preview at Section 34.

Four optimized native runs per build used dark Split at 1200x760 points on
an M2 MacBook Air (Mac14,2, 8 GB, macOS 15.6.1, built-in 60 Hz display).
Each run committed 240 synthetic unsaved replacements in the same visible
paragraph of a 200 KiB Markdown file over two seconds. The probe joined the
painted marker in the preview to its Metal drawable's presentation time.
The measurement begins at buffer commit and excludes OS keyboard and remote
file delivery.

| Metric across runs | Split `a95c72db` | Advancing preview `b77c59a9` |
| --- | ---: | ---: |
| Distinct edits presented, out of 240 | 32–61 | 61–71 |
| Longest gap between distinct edits | 33.33–1,000 ms | 33.33–50.00 ms |
| Displayed edit age, p95 | 88.25–954.46 ms | 87.87–105.34 ms |
| Displayed edit age, p99 | 88.92–1,037.79 ms | 88.54–106.45 ms |
| Final commit to matching presentation | 71.27–72.72 ms | 71.09–82.16 ms |
| Drawable gap, p95 and p99 | 16.67 ms | 16.67 ms |

All eight runs presented the final edit, and each lacked one drawable
timestamp. Between observed drawables, two candidate runs had one
estimated empty refresh slot each. The other six had zero.

Workspace PNG, JPEG, GIF and WebP images resolve relative to the
document's folder. A parent segment can stay within the workspace. The
server compares the captured workspace path with the session's current
path before it opens the asset and refuses symlinks beneath the resolved
workspace. A preview keeps those assets only while it is open. Its
image reads use separate slots from editing. Terminal errors show the
alt text, a reason and Retry. Web URLs, absolute paths and paths that
escape the workspace stay as alt text.

`a_presented_retry_reads_from_the_replacement_machine_route` holds an
image response on the old route and changes the machine endpoint. Desk
shows the connection reason and Retry. Retrying in the open preview
paints the replacement pixels and keeps the other machine's identical
path separate. The fixture uses real local sockets and scripted Desk
presentation.

Expanded preview canvases check the presented stable ID and revision immediately
on Down. Layout keys come from the document worker; one modal owns a finite tile
observer. Closing invalidates publication; already-admitted preparation may finish
only its finite registrations, without demands or inline notes. Previously selected
frames retain ordinary image resolution. Whole-modal retirement shares the existing
256-item cap and caller-drop fallback. Light/dark expansion captures 353/354 show
the fitted canvas; an old/new capture pair and display cadence remain unmeasured.

## Image sources

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| A relative source resolves against the document's folder (`../images/a.png` from `docs/help/readme.md` reads `docs/images/a.png`) | [Documents: Image sources](../ev-view/documents.md#image-sources) | Implemented for workspace file previews | `a_workspace_image_retries_from_the_presented_row` | Native sibling image in both themes | The normalized path stays within the captured workspace |
| Percent-encoding is decoded once; a query or fragment is ignored | [Documents: Image sources](../ev-view/documents.md#image-sources) | Implemented for workspace file previews | `a_workspace_image_retries_from_the_presented_row` | Native Split with both URL suffixes and `%20`, `%3F` and `%23` in a sibling filename | Equivalent paths share one read. Escaped delimiters remain part of the filename |
| The request goes to the server and session that supplied the document, or to the same skill | [Documents: Image sources](../ev-view/documents.md#image-sources) | Implemented for workspace file previews | `a_workspace_image_retries_from_the_presented_row`, `document_images_refuse_unverified_or_obsolete_routes` | Native local daemon | Separate machine, session, root and document identity. Skill assets remain missing |
| A source starting with `/` fails with `Image paths must be document-relative` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Alt text | `md_preview/images.rs` path admission | None | No read starts |
| A source climbing above the workspace root fails with `Image escapes the document root` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Alt text | `md_preview/images.rs` path admission | None | No read starts |
| A backslash, a colon in a path, a control character or a leading `//` fails with `Invalid image path` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Alt text | `md_preview/images.rs` path admission | None | No read starts |
| `file:`, `data:` or another scheme, or a URL with a user name or password, fails with `Only HTTP(S) and document-relative images are supported` | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| An `http` or `https` image downloads from the viewer's machine as soon as the preview draws | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | The host sees your address; keep the old warning |
| The downloader resolves the host first and refuses any non-public address (loopback, private, link-local) | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| It follows at most 5 redirects, checks each, uses no proxy, and gives up after 15 seconds | [Documents: Image sources](../ev-view/documents.md#image-sources) | Missing | None | None | |
| One image is at most 8 MiB; 32 MiB of decoded images are kept per document; server-side formats are PNG, JPEG, GIF, WebP | [Documents: Image sources](../ev-view/documents.md#image-sources) | Implemented with a shared encoded-byte budget | `document_images_refuse_unverified_or_obsolete_routes`, Raster decode tests | Native workspace PNG | Each read is capped at 8 MiB. The picture store caps retained workspace encodings at 32 MiB. Decoded pixels and textures use the normal store budgets |

## The file editor

| Scenario | Old behavior | New | Test | Capture | Notes |
| --- | --- | --- | --- | --- | --- |
| The editor opens in NORMAL mode; `i` types; Esc returns | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `it_opens_in_normal_mode_and_i_types_and_escape_returns` | None |  |
| The footer shows the mode, `Ln 12, Col 4`, and `Modified` when the text differs from the saved file | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Implemented (`ev-edit/src/editor.rs`) | interaction: `ev-edit/tests/widget.rs` `typing_rebuilds_one_line` | None | Hosted in file tabs (`ev-desk/src/document.rs`); `Modified` shows after an edit and goes at a save |
| Lines changed since Git `HEAD` are marked beside the line numbers | [Documents: The file editor](../ev-view/documents.md#the-file-editor) | Implemented (`ev-edit/src/changes.rs`) | unit: `ev-edit/src/changes.rs` `added_modified_and_deleted_lines` | None | The application gives the editor the HEAD text |
| A file opens from Cmd-P, from Cmd-E or `/files`, from a file link in an answer | [Documents: Open a file](../ev-view/documents.md#open-a-file) | Implemented (`file_tabs.rs`, `feed_ops.rs`, `files_ops.rs`) | `a_click_on_a_file_of_the_tree_opens_it_in_a_tab`, `cmd_p_lists_the_workspace_files_asked_for_folder_by_folder_and_opens_one`, `a_file_link_opens_the_file_in_a_tab` | Native Cmd-P, then Split | Cmd-E and `/files` open the Files tree. A new Markdown tab from a link starts in Preview. New tabs from the tree and Cmd-P start in Edit |
| One file is open per session; with unsaved edits another is refused: `Save or explicitly discard the open draft before opening another file` | [Documents: Open a file](../ev-view/documents.md#open-a-file) | In progress (`ev-desk/src/file_tabs.rs`) | interaction: `ev-desk/tests/file_tabs.rs` `a_second_open_of_the_same_file_shows_its_tab`, `an_absolute_path_stays_absolute_and_is_not_the_relative_one` | None | Differs by decision (open on the pull request): one tab per file, a second open shows it, and another file may open over unsaved edits. Tab identity is machine, workspace and path; an absolute path that stays absolute is keyed by machine and path alone; `open_file` first strips the session's workspace from a path inside it, so `/work/a.txt` opens the tab of `a.txt` there. Known split: `a/../b` and `b` are two tabs, because the server follows links before it applies a `..` and the viewer cannot know whether `a` is one |
| `i` `a` `I` `A` `o` `O` enter INSERT mode at the usual positions | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `insert_commands_enter_at_the_usual_places` | None |  |
| `h` `j` `k` `l`, `w` `b` `e`, `0` `^` `$`, `gg` `G` move; a count such as `5j` repeats | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `motions_take_counts` | None |  |
| `d` `c` `y` with a motion, and `dd` `cc` `yy`, delete, change, yank | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `operators_with_motions_and_doubled` | None |  |
| `x` `s` `D` `C` `S` `J` `r` are single-key edits | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `single_key_edits` | None |  |
| `p` and `P` paste from the system clipboard, where yanked and deleted text goes | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `linewise_yanks_paste_below_and_above` | None | A linewise yank pastes a line, as Vim does; the old editor split the line. `p` reads the clipboard as of the last copy or paste shortcut |
| `v`, `V` and Ctrl-V enter VISUAL, VISUAL LINE and VISUAL BLOCK | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/vim.rs`) | unit: `ev-edit/tests/vim.rs` `visual_block_selects_columns_and_c_repeats_on_every_row` | None |  |
| `u` undoes and Ctrl-R redoes | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `undo_and_redo_are_one_step_per_command_and_per_insert_block` | None | History keeps 1000 steps, the old editor 100 |
| `/` searches; `n` and `N` go to the next and previous match | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/find.rs`) | unit: `ev-edit/tests/vim.rs` `search_prompt_previews_cancels_and_steps`; `ev-edit/src/view.rs` `a_reveal_under_a_floating_bar_shows_the_line_below_it`; interaction: `ev-desk/tests/find_bar_buttons.rs` `the_editors_find_bar_floats_in_the_popup_look_with_ghost_icon_buttons` | screenshot read: poses `162-find-numbers-light`, `163-find-numbers-dark` | Cmd-F opens a find bar too. Decided difference (design system, #874): the bar is the conversation's find bar in look (`ev-edit` `FindLook`, filled by `chrome::search::editor_look`): it floats 8 inside the text area's top and right edges in the popup look instead of a row above the text, without the old `SOURCE` label, with Previous, Next and Close as ghost icon buttons; the line it goes to shows below it |
| `kj` typed within 200 ms in INSERT mode returns to NORMAL like Esc | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `kj_within_200_ms_leaves_insert_mode` | None |  |
| Arrows, Alt, Cmd move by character, word, line end, document end; Shift selects (not with Cmd-Up and Cmd-Down) | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `arrows_move_in_every_mode_and_shift_selects` | None | Alt-Right moves to the end of the word |
| Cmd-C, Cmd-X, Cmd-V, Cmd-A, Cmd-Z copy, cut, paste, select all, undo | [Documents: Edit](../ev-view/documents.md#edit) | Implemented (`ev-edit/src/doc.rs`) | unit: `ev-edit/tests/vim.rs` `clipboard_shortcuts_copy_cut_paste_and_select_all` | None |  |
| Cmd-S or `:w` saves | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-desk/tests/file_save.rs` `typing_then_w_sends_the_text_with_the_version_and_the_tab_is_clean`, `cmd_s_saves`, `a_save_in_flight_shows_as_saving_and_a_second_w_sends_nothing` | None | The save goes through `Hub::save_file`; a second `:w` while one is out sends nothing |
| `:q` closes, refused with unsaved edits; `:wq` or `:x` saves and closes | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/vim.rs`) | interaction: `ev-desk/tests/file_save.rs` `q_with_unsaved_edits_refuses_and_q_bang_discards`, `q_closes_a_clean_file_and_wq_saves_then_closes` | None | `:wq` closes when the save is accepted and no newer edit remains; with one the tab stays open and says `Saved, but newer edits remain unsaved. Save again before closing.` |
| `:q!` and "Discard draft" drop unsaved edits and nothing keeps a copy | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-desk/tests/file_save.rs` `q_with_unsaved_edits_refuses_and_q_bang_discards` | None | Nothing keeps a copy. Quitting the viewer with unsaved file edits is refused with the old words (`quitting_with_unsaved_file_edits_refuses_until_they_are_saved_or_discarded`); the window's red close button is refused the same way and shows the first dirty file (`ev-desk/tests/file_close_button.rs`) |
| A save sends the whole text with the version loaded; the server rejects it if the file changed on disk | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-desk/tests/file_save.rs` `typing_then_w_sends_the_text_with_the_version_and_the_tab_is_clean`; data: `ev-live/tests/file_requests.rs` `a_save_of_a_stale_version_writes_nothing_and_carries_the_servers_file` | None | A save never goes without a version; the server refuses an empty one as a conflict |
| After a failed save the draft stays; a changed or unknown outcome offers "Copy draft" and "Reload from disk" | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-desk/tests/file_save.rs` `a_refused_save_keeps_the_text_and_says_why`, `a_conflict_keeps_the_draft_and_reload_from_disk_shows_the_servers_file`; `ev-desk/tests/file_conflict_notice.rs` `a_conflict_says_it_once_and_offers_reload_and_copy`; `ev-desk/tests/file_uncertain.rs` (a cut connection says the outcome is unknown; the server's own word says the file was replaced); `ev-desk/tests/file_races.rs` `text_typed_while_a_reload_is_out_is_kept_and_the_files_text_is_offered` | None | A conflict shows Reload from disk with the file the server returned, after the question; an unreadable or lost answer is an unknown outcome. The conflict notice is the old viewer's advice, said once Decided difference (issue 874): Reload from disk and Copy draft take the secondary fill, no longer the toolkit button; the editor has no focus frame. |
| When another client controls the session the save offers "Take control to save" | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-desk/src/document.rs`, `file_doc.rs`, `file_tabs.rs` `settle_file_claims`) | interaction: `ev-desk/tests/file_control.rs` `take_control_claims_and_saves_the_same_text_against_the_same_version`, `a_claim_that_failed_keeps_the_draft_says_why_and_sends_no_save`, `a_claim_that_holds_while_the_tab_is_hidden_still_sends_the_save` | None | The button sends `Command::Claim` and follows it through `Requests::fate`; control held, the refused save is sent again with the buffer and the version it had (the old viewer left the second save to the reader); a failure keeps the draft and shows the server's words; a lost outcome says so |
| Closing with unsaved edits offers Save, Discard draft, Cancel | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (`ev-edit/src/session.rs`) | interaction: `ev-desk/tests/file_save.rs` `closing_a_dirty_tab_asks_and_cancel_keeps_it` | None | The draft editor's words (Keep Editing, Discard Changes, Save and Close) are `DRAFT_WORDS` |
| The editor accepts UTF-8 text files of at most 2.5 MiB; binary and larger files do not open | [Documents: Save and close](../ev-view/documents.md#save-and-close) | Implemented (decoded limit in `ev-protocol/src/event.rs`) | interaction: `ev-desk/tests/desk/file_tabs.rs` `a_binary_or_oversized_file_says_so_and_offers_no_retry`; data: `ev-desk/tests/desk/real_server.rs` `large_native_files_round_trip_with_json_escaping_and_git_head` | None | Older servers can still enforce their own limit. A file that is binary or too large has no retry |
