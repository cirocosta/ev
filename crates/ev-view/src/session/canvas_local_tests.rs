//! Pre-session scenes remain editable independently of attachment chips.

use super::*;

#[ev_gui::test]
fn local_canvas_save_is_not_a_session_or_flattened_attachment(cx: &mut ev_gui::TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        SessionView::empty(
            "local".into(),
            ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
            cx,
        )
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
    view.update(cx, SessionView::save_canvas);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| !view.canvases.loading) {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    view.update(cx, |view, cx| {
        assert_eq!(view.id, "");
        assert!(view.canvases.error.is_none(), "{:?}", view.canvases.error);
        assert_eq!(
            view.canvases.scenes.len(),
            1,
            "local Save must retain an editable scene without a server"
        );
        assert!(view.attaching.pending.is_empty(), "Save is not Attach");
        assert!(!view.canvas_dirty(cx));
        view.close_canvas(cx);
        assert!(view.canvases.draft.is_none());
        assert!(
            view.initial_has_work(cx),
            "memory-only scenes need close/quit protection"
        );
    });
}

fn wait_saved(view: &ev_gui::Entity<SessionView>, cx: &mut ev_gui::VisualTestContext) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| !view.canvases.loading) {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[ev_gui::test]
fn local_attachment_removal_keeps_scene_and_bind_reopens_editable(cx: &mut ev_gui::TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
    let (view, cx) =
        cx.add_window_view(|_, cx| SessionView::empty("local".into(), client.clone(), cx));
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
    let mark_id = ev_client::new_input_id();
    view.update(cx, |view, cx| {
        let marks = vec![ev_protocol::CanvasMark {
            id: mark_id.clone(),
            color: ev_protocol::CanvasColor::Red,
            mark: ev_protocol::CanvasMarkKind::Line(ev_protocol::CanvasStroke {
                start: ev_protocol::CanvasPoint { x: 10., y: 10. },
                end: ev_protocol::CanvasPoint { x: 80., y: 80. },
                width: 3.,
            }),
        }];
        view.canvases
            .editor
            .as_ref()
            .unwrap()
            .editor
            .update(cx, |editor, cx| {
                editor
                    .load_scene(crate::canvas_adapter::into_shapes(marks), cx)
                    .unwrap();
            });
        view.close_canvas(cx);
        assert!(
            view.canvases.confirm_close,
            "dirty close must ask before discarding"
        );
        assert!(view.canvas_dirty(cx));
        view.canvases.confirm_close = false;
        view.save_canvas(cx);
    });
    wait_saved(&view, cx);
    let transfers = view.update(cx, |view, cx| {
        view.attach_canvas_revision(cx);
        let key = view.attaching.pending[0].key;
        view.remove_attachment(key, cx);
        assert!(view.attaching.pending.is_empty());
        let mut transfers = view.initial_canvases();
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0].save.scene.marks[0].id, mark_id);
        transfers[0].save.scene.preview.reference = "a".repeat(64);
        transfers[0].receipt = Some(transfers[0].save.scene.clone());
        view.close_canvas(cx);
        assert!(
            view.has_image_edit(cx),
            "local saves are not restart-recoverable"
        );
        view.bind_empty(
            "bound",
            client,
            std::rc::Rc::default(),
            &super::super::initial::Origin {
                view: cx.entity(),
                images: vec![],
                uploaded: vec![],
                canvases: transfers.clone(),
            },
            cx,
        );
        assert!(view.initial_canvases().is_empty());
        assert!(
            !view.has_image_edit(cx),
            "bound saved scenes survive restart"
        );
        assert_eq!(view.canvases.latest().len(), 1);
        transfers
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(
                Draft::from_scene(transfers[0].receipt.clone().unwrap()),
                window,
                cx,
            );
            assert!(!view.canvas_dirty(cx));
            assert_eq!(view.canvas_marks(cx)[0].id, mark_id);
            assert!(
                view.canvases
                    .editor
                    .as_ref()
                    .unwrap()
                    .readonly_image
                    .is_none()
            );
            view.canvases.draft.as_mut().unwrap().name = "Edited again".into();
            assert!(view.canvas_dirty(cx), "reopened scene is an editable draft");
        });
    });
}

#[ev_gui::test]
fn local_canvas_count_is_bounded_and_saved_scenes_remain_accessible(
    cx: &mut ev_gui::TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        SessionView::empty(
            "local".into(),
            ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
            cx,
        )
    });
    for _ in 0..8 {
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
        view.update(cx, SessionView::save_canvas);
        wait_saved(&view, cx);
        view.update(cx, SessionView::close_canvas);
    }
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas(window, cx);
            assert_eq!(view.initial_canvases().len(), 8);
            assert!(
                view.canvases.show_library,
                "at the limit the library must still be reachable"
            );
            assert!(view.canvases.error.as_ref().unwrap().contains("limit is 8"));
            assert!(view.canvases.draft.as_ref().unwrap().saved.is_some());
        });
    });
}

#[ev_gui::test]
fn annotating_a_local_pin_does_not_replace_the_retained_scene_preview(
    cx: &mut ev_gui::TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        SessionView::empty(
            "local".into(),
            ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
            cx,
        )
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
    view.update(cx, SessionView::save_canvas);
    wait_saved(&view, cx);
    view.update(cx, |view, cx| {
        view.attach_canvas_revision(cx);
        view.attach_canvas_revision(cx);
        assert_eq!(
            view.attaching.pending.len(),
            1,
            "the same pin is not duplicated"
        );
        let key = view.attaching.pending[0].key;
        assert!(
            !view.attaching.pending[0].canvas,
            "a pinned PNG uses ordinary image markup"
        );
        let original = view.initial_canvases()[0].prepared.bytes.clone();
        let changed = Source::blank(16, 12).export(&[]).unwrap();
        let prepared = Arc::new(crate::images::prepare(&changed).unwrap());
        assert!(view.commit_markup(Some(key), &prepared, Arc::new(changed), None, cx));
        assert_eq!(view.initial_canvases()[0].prepared.bytes, original);
        view.attach_canvas_revision(cx);
        assert_eq!(
            view.attaching.pending.len(),
            2,
            "attaching the retained scene must not reuse a modified pin"
        );
        assert!(view.attaching.pending[1].preview_matches(&view.initial_canvases()[0].prepared));
    });
}
