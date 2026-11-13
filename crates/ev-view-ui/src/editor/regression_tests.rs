use super::*;

struct CappedComposer {
    editor: Entity<Editor>,
    scroll: ev_gui::ScrollHandle,
}

impl ev_gui::Render for CappedComposer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w_full().child(
            div()
                .id("capped-composer")
                .debug_selector(|| "capped-composer".into())
                .max_h(px(220.))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(self.editor.clone()),
        )
    }
}

#[ev_gui::test]
fn capped_composer_reveals_edits_and_navigation_but_preserves_manual_reading(
    cx: &mut ev_gui::TestAppContext,
) {
    let (fixture, cx) = cx.add_window_view(|window, cx| {
        cx.bind_keys(bindings());
        let editor = cx.new(|cx| Editor::new("Message", cx).composer());
        window.focus(&editor.read(cx).focus);
        let scroll = editor.read(cx).composer_scroll_handle().unwrap();
        CappedComposer { editor, scroll }
    });
    cx.simulate_resize(size(px(400.), px(300.)));
    let (editor, scroll) = fixture.read_with(cx, |fixture, _| {
        (fixture.editor.clone(), fixture.scroll.clone())
    });
    let draw = |cx: &mut ev_gui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear());
    };
    let visible_caret = |cx: &mut ev_gui::VisualTestContext| {
        cx.run_until_parked();
        draw(cx);
        let viewport = cx.debug_bounds("capped-composer").unwrap();
        assert!(viewport.size.height <= px(220.));
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped().unwrap();
            let caret = shaped.bounds.origin + shaped.position(editor.cursor());
            assert!(
                caret.y >= viewport.top() && caret.y + shaped.line_height <= viewport.bottom(),
                "caret {caret:?} must fit in {viewport:?}"
            );
        });
    };
    draw(cx);
    let text = (1..=30)
        .map(|n| format!("Disposable QA row {n:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())));
    cx.simulate_keystrokes("cmd-v");
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.text().to_owned()),
        text
    );
    visible_caret(cx);

    let position = cx.debug_bounds("capped-composer").unwrap().center();
    cx.simulate_mouse_move(position, None, ev_gui::Modifiers::default());
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(10000.))),
        ..Default::default()
    });
    draw(cx);
    assert_eq!(
        scroll.offset().y,
        px(0.),
        "manual wheel can return to the first row"
    );
    for _ in 0..3 {
        editor.update(cx, |_, cx| cx.notify());
        draw(cx);
        assert_eq!(
            scroll.offset().y,
            px(0.),
            "passive redraw must not reveal the unchanged caret"
        );
    }
    cx.simulate_input(" END-MARKER");
    assert!(editor.read_with(cx, |editor, _| editor.text().ends_with(" END-MARKER")));
    visible_caret(cx);
    for keys in ["cmd-up", "down", "cmd-down", "up"] {
        cx.simulate_keystrokes(keys);
        visible_caret(cx);
        if matches!(keys, "cmd-up" | "down") {
            assert_eq!(
                scroll.offset().y,
                px(0.),
                "near-start navigation stays at the top"
            );
        }
    }
}

struct NestedComposer(Entity<Editor>);

impl ev_gui::Render for NestedComposer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().justify_center().child(
            div().w_full().child(
                div().flex().items_start().child(
                    div()
                        .id("nested-composer")
                        .flex_1()
                        .min_w_0()
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .child(self.0.clone()),
                ),
            ),
        )
    }
}

// flex layout asks for each width many times; each shape looks up and copies
// every line, so a long draft's frames would grow with those asks.
#[ev_gui::test]
fn a_frame_shapes_each_width_once_and_a_key_only_the_changed_line(cx: &mut ev_gui::TestAppContext) {
    let (fixture, cx) = cx.add_window_view(|window, cx| {
        let editor = cx.new(|cx| Editor::new("Message", cx).composer());
        window.focus(&editor.read(cx).focus);
        NestedComposer(editor)
    });
    cx.simulate_resize(size(px(400.), px(300.)));
    let editor = fixture.read_with(cx, |fixture, _| fixture.0.clone());
    let lines = 30;
    cx.update(|_, cx| editor.update(cx, |e, cx| e.set_text(&"row\n".repeat(lines - 1), cx)));
    cx.run_until_parked();
    let stats = |cx: &mut ev_gui::VisualTestContext| {
        cx.update(|_, cx| cx.text_system().line_layout_cache_stats())
    };
    let before = stats(cx);
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.replace_text_in_range(None, "a", window, cx));
    });
    let after = stats(cx);
    assert_eq!(after.shaped - before.shaped, 1);
    let lookups = usize::try_from(after.hits - before.hits).unwrap();
    assert!(lookups <= 2 * lines, "{lookups} lookups of {lines} lines");
}

#[ev_gui::test]
fn painting_skips_only_lines_far_outside_the_mask(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new("", cx);
        editor.text = "row\n".repeat(19) + "row";
        editor
    });
    cx.update(|window, cx| {
        let prepared = EditorElement {
            editor: editor.clone(),
        }
        .prepare(window, cx);
        let shaped = Shaped {
            revision: 0,
            bounds: Bounds::new(point(px(0.), px(-100.)), size(px(200.), px(400.))),
            line_height: px(20.),
            lines: shape(window, &prepared, None),
        };
        let mask = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(40.)));
        let tops: Vec<_> = shaped.showing(mask).map(|(at, _)| at.y).collect();
        // two rows are in the mask, and the two either side can hang into it.
        assert_eq!(
            tops,
            [px(-40.), px(-20.), px(0.), px(20.), px(40.), px(60.)]
        );
    });
}

#[ev_gui::test]
fn single_line_keeps_long_query_and_caret_in_one_visible_row(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let mut editor = Editor::new("Search", cx).single_line();
        editor.set_text(&"界abc ".repeat(50), cx);
        window.focus(&editor.focus);
        editor
    });
    cx.simulate_resize(size(px(140.), px(80.)));
    let check = |cx: &mut ev_gui::VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear());
        editor.read_with(cx, |editor, _| {
            let shaped = editor.shaped().unwrap();
            assert_eq!(shaped.lines.len(), 1);
            assert_eq!(shaped.lines[0].wrap_boundaries(), []);
            assert_eq!(shaped.bounds.size.height, shaped.line_height);
            let caret = shaped.bounds.origin + shaped.position(editor.cursor());
            assert!(caret.x >= px(0.) && caret.x < px(140.), "caret: {caret:?}");
            assert_eq!(
                editor.offset_at(point(caret.x, caret.y + px(2.))),
                Some(editor.cursor())
            );
        });
    };
    check(cx);
    for action in [0, 1, 2, 3, 4] {
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| match action {
                0 => editor.text_start(&TextStart, window, cx),
                1 => editor.right(&Right, window, cx),
                2 => editor.text_end(&TextEnd, window, cx),
                3 => editor.left(&Left, window, cx),
                _ => editor.select_left(&SelectLeft, window, cx),
            });
        });
        check(cx);
    }
}

#[ev_gui::test]
fn navigation_matches_complete_grapheme_boundaries(cx: &mut ev_gui::TestAppContext) {
    use ev_gui::AppContext as _;
    for text in [
        "",
        "abc\r\n",
        "e\u{301}a",
        "🇺🇸🇫🇷🇩",
        "👩\u{200d}👩\u{200d}👧",
        "\u{600}a\u{301}b",
        "क्षि",
        "\r\n\r\r\n",
    ] {
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.text = text.into();
            let boundaries: Vec<_> = text.grapheme_indices(true).map(|(i, _)| i).collect();
            for offset in 0..=text.len() + 1 {
                assert_eq!(
                    editor.previous_boundary(offset),
                    boundaries
                        .iter()
                        .rev()
                        .find(|&&i| i < offset)
                        .copied()
                        .unwrap_or(0),
                    "previous {text:?}/{offset}"
                );
                assert_eq!(
                    editor.next_boundary(offset),
                    boundaries
                        .iter()
                        .find(|&&i| i > offset)
                        .copied()
                        .unwrap_or(text.len()),
                    "next {text:?}/{offset}"
                );
            }
            for start in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                for end in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                    let expected = byte_to_utf16(text, start)..byte_to_utf16(text, end);
                    assert_eq!(editor.range_to_utf16(&(start..end)), expected);
                }
            }
            for start in 0..=text.encode_utf16().count() + 2 {
                for end in 0..=text.encode_utf16().count() + 2 {
                    let expected = utf16_to_byte(text, start)..utf16_to_byte(text, end);
                    assert_eq!(editor.range_from_utf16(&(start..end)), expected);
                }
            }
            editor
        });
    }
}

#[ev_gui::test]
fn caret_keeps_visual_wrap_order_when_glyph_indices_decrease(cx: &mut ev_gui::TestAppContext) {
    use std::sync::Arc;
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new("", cx);
        editor.text = "0123456789".into();
        editor
    });
    cx.update(|window, cx| {
        let prepared = EditorElement {
            editor: editor.clone(),
        }
        .prepare(window, cx);
        let original = shape(window, &prepared, None).remove(0);
        let run = &original.unwrapped_layout.runs[0];
        let glyphs = [0, 8, 4]
            .into_iter()
            .zip([0., 10., 20.])
            .map(|(index, x)| {
                let mut glyph = run.glyphs[0].clone();
                glyph.index = index;
                glyph.position = point(px(x), px(0.));
                glyph
            })
            .collect();
        let mut line = WrappedLine::default();
        *line = Arc::new(ev_gui::WrappedLineLayout {
            unwrapped_layout: Arc::new(ev_gui::LineLayout {
                width: px(30.),
                len: 10,
                runs: vec![ev_gui::ShapedRun {
                    font_id: run.font_id,
                    glyphs,
                }],
                ..Default::default()
            }),
            wrap_boundaries: [
                ev_gui::WrapBoundary {
                    run_ix: 0,
                    glyph_ix: 1,
                },
                ev_gui::WrapBoundary {
                    run_ix: 0,
                    glyph_ix: 2,
                },
            ]
            .into_iter()
            .collect(),
            wrap_width: Some(px(20.)),
            clamp_width: None,
        });
        line.text = "0123456789".into();
        let shaped = Shaped {
            revision: 0,
            bounds: Bounds::new(point(px(0.), px(0.)), size(px(20.), px(60.))),
            line_height: px(20.),
            lines: vec![line],
        };
        assert_eq!(shaped.position(6), point(px(0.), px(20.)));
    });
}

#[test]
fn mention_spans_shift_and_overlaps_drop_identity() {
    let original = Mention {
        range: 4..12,
        key: "repo-identity".into(),
    };
    let mut mentions = vec![original.clone()];
    edit_mentions(&mut mentions, &(0..0), "日本".len());
    assert_eq!(mentions[0].range, 10..18);
    edit_mentions(&mut mentions, &(18..18), 3);
    assert_eq!(
        mentions[0].range,
        10..18,
        "insertion after token keeps identity"
    );
    edit_mentions(&mut mentions, &(12..12), 1);
    assert!(
        mentions.is_empty(),
        "insertion inside token removes its side effects"
    );
    for range in [0..5, 5..6, 4..12, 0..20] {
        let mut mentions = vec![original.clone()];
        edit_mentions(&mut mentions, &range, 0);
        assert!(mentions.is_empty(), "overlapping deletion {range:?}");
    }
}

#[ev_gui::test]
fn typed_mentions_are_not_reconstructed_from_pasted_text(cx: &mut ev_gui::TestAppContext) {
    use ev_gui::AppContext as _;
    cx.new(|cx| {
        let mut editor = Editor::new("", cx);
        editor.set_text("日本 @rep", cx);
        let (range, query) = editor.mention_query().unwrap();
        assert_eq!(query, "rep");
        editor.insert_mention(range, "répo", "opaque-id".into(), cx);
        assert_eq!(editor.text(), "日本 @répo ");
        assert_eq!(editor.mentions()[0].range, 7..13);
        let text = editor.text().to_owned();
        editor.set_text(&text, cx);
        assert!(
            editor.mentions().is_empty(),
            "programmatic replacement/paste is plain text"
        );
        editor
    });
}

#[ev_gui::test]
fn draft_save_keeps_unchanged_mentions_and_remaps_edited_unicode(cx: &mut ev_gui::TestAppContext) {
    cx.new(|cx| {
        let mut editor = Editor::new("", cx).composer();
        editor.set_text("雪 @", cx);
        editor.insert_mention(4..5, "dir:~/語", "directory".into(), cx);
        let original = editor.mentions().to_vec();
        let (revision, text) = editor.draft_snapshot().unwrap();
        let revision = editor.apply_draft(revision, &text, cx).unwrap();
        assert_eq!(editor.mentions(), original);
        let edited = format!("前置き\n{text}後ろ @repo:unaccepted");
        let revision = editor.apply_draft(revision, &edited, cx).unwrap();
        assert_eq!(editor.mentions().len(), 1);
        let mention = &editor.mentions()[0];
        assert_eq!(mention.key, "directory");
        assert_eq!(mention.range.start, "前置き\n雪 ".len());
        assert_eq!(&editor.text()[mention.range.clone()], "@dir:~/語");
        let mentions = editor.mentions().to_vec();
        assert!(editor.apply_draft(revision - 1, "stale", cx).is_err());
        assert_eq!(editor.text(), edited);
        assert_eq!(editor.mentions(), mentions);
        editor
    });
}

#[ev_gui::test]
fn draft_save_reorders_surviving_mentions_without_creating_typed_identities(
    cx: &mut ev_gui::TestAppContext,
) {
    cx.new(|cx| {
        let mut editor = Editor::new("", cx).composer();
        editor.set_text("@ @ @", cx);
        editor.insert_mention(4..5, "folder:雪", "folder".into(), cx);
        editor.insert_mention(2..3, "repo:old", "repository".into(), cx);
        editor.insert_mention(0..1, "project:Research", "project".into(), cx);
        let (revision, _) = editor.draft_snapshot().unwrap();
        editor
            .apply_draft(revision, "@folder:雪\n@project:Research @repo:typed", cx)
            .unwrap();
        assert_eq!(
            editor.mentions(),
            [
                Mention {
                    range: 0.."@folder:雪".len(),
                    key: "folder".into()
                },
                Mention {
                    range: "@folder:雪\n".len().."@folder:雪\n@project:Research".len(),
                    key: "project".into(),
                },
            ],
        );
        editor
    });
}

#[ev_gui::test]
fn draft_save_drops_removed_changed_and_ambiguous_mentions(cx: &mut ev_gui::TestAppContext) {
    cx.new(|cx| {
        let mut editor = Editor::new("", cx).composer();
        for (original, edited) in [
            ("@", "removed"),
            ("@", "@repo:changed"),
            ("@", "@repo:accepted @repo:accepted"),
            ("@ @repo:accepted", "@repo:accepted"),
            ("@ @repo:accepted", "prefix @repo:accepted @repo:accepted"),
        ] {
            editor.set_text(original, cx);
            editor.insert_mention(0..1, "repo:accepted", "opaque-id".into(), cx);
            let (revision, _) = editor.draft_snapshot().unwrap();
            let revision = editor.apply_draft(revision, edited, cx).unwrap();
            assert!(editor.mentions().is_empty(), "{original:?} -> {edited:?}");
            editor.apply_draft(revision, "@repo:accepted", cx).unwrap();
            assert!(
                editor.mentions().is_empty(),
                "saving cannot restore a lost identity"
            );
        }
        editor.set_text("@ @", cx);
        editor.insert_mention(2..3, "same", "second".into(), cx);
        editor.insert_mention(0..1, "same", "first".into(), cx);
        let original = editor.mentions().to_vec();
        let (revision, text) = editor.draft_snapshot().unwrap();
        editor.apply_draft(revision, &text, cx).unwrap();
        assert_eq!(
            editor.mentions(),
            original,
            "an unchanged draft is unambiguous"
        );
        editor
    });
}

#[ev_gui::test]
fn ime_overlap_invalidates_mention_and_preserves_provisional_range(
    cx: &mut ev_gui::TestAppContext,
) {
    let (editor, cx) = cx.add_window_view(|_, cx| {
        let mut editor = Editor::new("", cx);
        editor.set_text("@r", cx);
        editor.insert_mention(0..2, "repo", "repo".into(), cx);
        editor
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.replace_and_mark_text_in_range(Some(1..2), "語", None, window, cx);
            assert_eq!(editor.mentions(), []);
            assert_eq!(editor.provisional_range(), Some(&(1..4)));
            assert!(editor.mention_query().is_none());
        });
    });
}

/// The drawn text is copied once per revision, so an edit that skipped the
/// revision would draw stale text.
#[ev_gui::test]
fn every_edit_reaches_the_next_frame(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("", cx));
    let edits: [fn(&mut Editor, &mut Window, &mut Context<Editor>); 5] = [
        |e, _, cx| e.set_text("one @r", cx),
        |e, w, cx| e.replace_text_in_range(None, "two", w, cx),
        |e, w, cx| e.replace_and_mark_text_in_range(None, "語", None, w, cx),
        |e, w, cx| e.replace_text_in_range(None, "three", w, cx),
        |e, _, cx| {
            let end = e.text.len();
            e.insert_mention(end - 1..end, "repo", "id".into(), cx);
        },
    ];
    let mut drawn = Vec::new();
    for edit in edits {
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                edit(e, window, cx);
                drawn.push(e.text.clone());
            });
            window.draw(cx).clear();
        });
        editor.read_with(cx, |e, _| {
            assert_eq!(e.last_painted_text().unwrap().1, e.text);
        });
    }
    assert!(drawn.windows(2).all(|pair| pair[0] != pair[1]));
    let (first, second) = cx.update(|window, cx| {
        let element = EditorElement {
            editor: editor.clone(),
        };
        (element.prepare(window, cx), element.prepare(window, cx))
    });
    assert_eq!(
        first.text.as_ptr(),
        second.text.as_ptr(),
        "one revision, one copy"
    );
}

#[ev_gui::test]
fn removing_one_mention_preserves_unicode_and_other_identities(cx: &mut ev_gui::TestAppContext) {
    let editor = cx.new(|cx| Editor::new("", cx));
    editor.update(cx, |e, cx| {
        e.set_text("雪 @ and @", cx);
        e.insert_mention(4..6, "project:ev", "project".into(), cx);
        let end = e.text().len();
        e.insert_mention(end - 1..end, "repo:owner/app#main", "repo".into(), cx);
        assert!(e.remove_mention("project", cx));
        assert_eq!(e.text(), "雪 and @repo:owner/app#main ");
        assert_eq!(e.mentions().len(), 1);
        assert_eq!(e.mentions()[0].key, "repo");
        let mention = &e.mentions()[0];
        assert_eq!(&e.text()[mention.range.clone()], "@repo:owner/app#main");
        e.set_enabled(false, cx);
        assert!(!e.remove_mention("repo", cx));
        assert_eq!(e.mentions().len(), 1);
    });
}
