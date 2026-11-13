use super::super::attaching::Upload;
use super::*;
use ev_gui::{Styled as _, TestAppContext, VisualTestContext, point, px};
use std::io::{BufRead as _, Read as _, Write as _};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn png() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        80,
        60,
        image::Rgba([255, 255, 255, 255]),
    ))
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    bytes.into_inner()
}

fn attachment(reference: &str) -> ev_protocol::Attachment {
    ev_protocol::Attachment {
        reference: reference.into(),
        name: "Screenshot.png".into(),
        mime: "image/png".into(),
        width: 80,
        height: 60,
        size: 0,
    }
}

fn saved(reference: &str) -> Saved {
    let bytes = Arc::new(png());
    (
        Arc::new(images::prepare(&bytes).unwrap()),
        bytes,
        Some(attachment(reference)),
    )
}

fn setup(
    cx: &mut TestAppContext,
    client: ev_client::Client,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "annotation-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    (view, cx)
}

// both GET and POST use real sockets; virtual executor timers cannot stand in for I/O.
fn server(fail: bool) -> (ev_client::Client, mpsc::Receiver<(String, Vec<u8>)>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            let tx = tx.clone();
            std::thread::spawn(move || {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    let Ok(read) = reader.read_line(&mut line) else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let post = head.starts_with("POST ");
                if tx.send((head, body)).is_err() {
                    return;
                }
                let (status, reply) = if post && fail {
                    ("500 Internal Server Error", b"save failed".to_vec())
                } else if post {
                    (
                        "200 OK",
                        serde_json::to_vec(&attachment("annotated")).unwrap(),
                    )
                } else {
                    ("200 OK", png())
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                )
                .unwrap();
                let _ = stream.write_all(&reply);
            });
        }
    });
    (client, rx)
}

async fn wait_for(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    ready: impl Fn(&SessionView) -> bool,
) {
    for _ in 0..200 {
        cx.run_until_parked();
        if view.read_with(cx, |v, _| ready(v)) {
            return;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    panic!("annotation lifecycle did not complete");
}

async fn open_pending(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> u64 {
    let key = view.update(cx, |v, _| {
        v.restore_attachments(&[
            attachment("before"),
            attachment("original"),
            attachment("after"),
        ]);
        v.attaching.pending[1].key
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
    wait_for(view, cx, |v| {
        v.attaching
            .preview
            .as_ref()
            .is_some_and(|p| p.source.is_some())
    })
    .await;
    cx.run_until_parked();
    // the header keeps the way out; the tools wait behind a right-click.
    for selector in ["annotation-hint", "annotation-Cancel", "annotation-Apply"] {
        assert!(cx.debug_bounds(selector).is_some(), "missing {selector}");
    }
    assert!(cx.debug_bounds("annotation-menu").is_none());
    assert!(cx.debug_bounds("preview-annotate").is_none());
    let before = cx.debug_bounds("preview-image").unwrap();
    let panel = cx
        .debug_bounds("preview-panel")
        .expect("opaque modal panel");
    let caption = cx.debug_bounds("preview-caption").unwrap();
    let apply = cx.debug_bounds("annotation-Apply").unwrap();
    assert!(
        apply.bottom() <= before.top(),
        "actions belong in the header"
    );
    let at = cx.debug_bounds("annotation-sheet").unwrap().center();
    cx.simulate_mouse_down(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
    cx.simulate_mouse_up(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
    cx.run_until_parked();
    let menu = cx
        .debug_bounds("annotation-menu")
        .expect("right-click menu");
    assert_eq!(
        (menu.left(), menu.top()),
        (at.x, at.y),
        "opens at the pointer"
    );
    assert!(
        menu.right() > before.right() && menu.bottom() > before.bottom(),
        "the menu overhangs the small image: {menu:?} over {before:?}"
    );
    // a row past the image's edge still takes the click, inside the preview.
    let medium = cx.debug_bounds("annotation-Medium").unwrap();
    assert!(medium.top() > before.bottom());
    cx.simulate_click(medium.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("annotation-menu").is_none(),
        "a choice closes it"
    );
    assert!(
        cx.debug_bounds("preview").is_some(),
        "the preview stays open"
    );
    cx.simulate_mouse_down(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
    cx.simulate_mouse_up(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("annotation-menu").is_none());
    assert!(
        cx.debug_bounds("preview").is_some(),
        "escape closed only the menu"
    );
    assert!(cx.debug_bounds("preview-Arrow").is_none());
    assert!(panel.left() <= before.left() && panel.right() >= before.right());
    assert!(panel.top() <= caption.top() && panel.bottom() >= before.bottom());
    click(cx, "preview-caption");
    view.read_with(cx, |v, _| {
        assert!(
            v.attaching.preview.is_some(),
            "caption click stays inside modal"
        );
    });
    assert_eq!(cx.debug_bounds("preview-image").unwrap().size, before.size);
    assert!(cx.debug_bounds("preview").is_some());
    assert!(cx.debug_bounds("annotation-overlay").is_none());
    cx.simulate_keystrokes("r");
    cx.simulate_keystrokes("space");
    assert!(
        cx.debug_bounds("preview").is_some(),
        "initial editor owns keys"
    );
    cx.simulate_keystrokes("a");
    // a real press of space ends with its release, which hands the sheet
    // back from panning.
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("space").unwrap(),
    });
    cx.run_until_parked();
    key
}

/// Clicks a control; the tools live in the menu a right-click opens.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    if cx.debug_bounds(selector).is_none()
        && let Some(sheet) = cx.debug_bounds("annotation-sheet")
    {
        let at = sheet.center();
        cx.simulate_mouse_down(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
        cx.simulate_mouse_up(at, ev_gui::MouseButton::Right, ev_gui::Modifiers::default());
        cx.run_until_parked();
    }
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
}

fn request(requests: &mpsc::Receiver<(String, Vec<u8>)>, route: &str) -> (String, Vec<u8>) {
    requests
        .try_iter()
        .find(|(head, _)| head.lines().next() == Some(route))
        .unwrap_or_else(|| panic!("missing request {route}"))
}

fn assert_marked(bytes: &[u8]) {
    assert_eq!(image::guess_format(bytes).unwrap(), image::ImageFormat::Png);
    let pixels = image::load_from_memory(bytes).unwrap().to_rgba8();
    assert_eq!(pixels.dimensions(), (80, 60));
    assert!(
        pixels
            .pixels()
            .filter(|p| p[0] > p[1].saturating_add(40) && p[0] > p[2].saturating_add(40))
            .count()
            > 20,
        "export must contain a visible red stroke"
    );
    assert_eq!(pixels.get_pixel(0, 0), &image::Rgba([255, 255, 255, 255]));
}

fn stroke(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let bounds = cx.debug_bounds("preview-image").unwrap();
    let start = bounds.origin + point(bounds.size.width * 0.2, bounds.size.height * 0.2);
    let end = bounds.origin + point(bounds.size.width * 0.8, bounds.size.height * 0.8);
    cx.simulate_mouse_down(
        start,
        ev_gui::MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    for fraction in [0.25, 0.5, 0.75, 1.] {
        cx.simulate_mouse_move(
            start + (end - start) * fraction,
            Some(ev_gui::MouseButton::Left),
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
    cx.run_until_parked();
}

fn arm(view: &mut SessionView, save_id: u64) {
    view.attaching.saving_markup = Some(save_id);
    view.attaching.markup.as_mut().unwrap().saving = Some(save_id);
}

#[ev_gui::test]
async fn annotation_tools_stay_in_preview_and_empty_apply_does_not_upload(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    let key = open_pending(&view, cx).await;
    click(cx, "annotation-Rectangle");
    click(cx, "annotation-Blue");
    click(cx, "annotation-Apply");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.attaching.markup.is_some(), "empty Apply stays disabled");
        assert_eq!(v.attaching.preview.as_ref().unwrap().target, Some(key));
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("original"))
        );
    });
    assert!(cx.debug_bounds("annotation-sheet").is_some());
    click(cx, "annotation-Cancel");
    view.read_with(cx, |v, _| {
        assert!(v.attaching.preview.is_none());
        assert!(v.attaching.markup.is_none());
    });
    assert!(cx.debug_bounds("annotation-overlay").is_none());
    assert!(
        !requests
            .try_iter()
            .any(|(head, _)| head.starts_with("POST "))
    );
}

#[ev_gui::test]
async fn save_uploads_marked_png_and_replaces_only_the_pending_target(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    let key = open_pending(&view, cx).await;
    view.read_with(cx, |v, _| {
        assert_eq!(v.attaching.preview.as_ref().unwrap().target, Some(key));
    });
    let keys = view.read_with(cx, |v, _| {
        v.attaching
            .pending
            .iter()
            .map(|p| p.key)
            .collect::<Vec<_>>()
    });
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    request(
        &requests,
        "GET /v1/sessions/annotation-session/blobs/original HTTP/1.1",
    );
    let (post, bytes) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert!(
        post.to_ascii_lowercase()
            .contains("content-type: image/png")
    );
    assert_marked(&bytes);
    view.read_with(cx, |v, _| {
        assert_eq!(
            v.attaching
                .pending
                .iter()
                .map(|p| p.key)
                .collect::<Vec<_>>(),
            keys
        );
        assert_eq!(
            v.attaching.pending[0].state,
            Upload::Ready(attachment("before"))
        );
        let Upload::Ready(a) = &v.attaching.pending[1].state else {
            panic!("replacement not ready")
        };
        assert_eq!(
            (a.reference.as_str(), a.name.as_str()),
            ("annotated", "Screenshot.png")
        );
        assert_eq!(
            v.attaching.pending[2].state,
            Upload::Ready(attachment("after"))
        );
        assert!(v.attaching.preview.is_none());
    });
}

#[ev_gui::test]
async fn failed_upload_keeps_original_and_the_same_editable_markup(cx: &mut TestAppContext) {
    let (client, requests) = server(true);
    let (view, cx) = setup(cx, client);
    open_pending(&view, cx).await;
    stroke(cx);
    let editor = view.read_with(cx, |v, _| {
        v.attaching.markup.as_ref().unwrap().editor.clone()
    });
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.saving_markup.is_none()).await;
    view.read_with(cx, |v, _| {
        let markup = v.attaching.markup.as_ref().unwrap();
        assert_eq!(
            markup.editor, editor,
            "failure must not rebuild the editor and lose its marks"
        );
        assert!(markup.saving.is_none());
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("original"))
        );
        assert!(v.attaching.preview.is_some());
    });
    assert!(
        cx.debug_bounds("annotation-error").is_some(),
        "save errors remain visible"
    );
    let (_, first) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_marked(&first);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.saving_markup.is_none()).await;
    let (_, second) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_marked(&second);
    assert_eq!(first, second, "retry must retain the actual marks");
}

#[ev_gui::test]
async fn canceled_save_cannot_replace_a_reopened_editor(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    let key = open_pending(&view, cx).await;
    view.update(cx, |v, cx| {
        let id = v.attaching.markup.as_ref().unwrap().editor_id;
        arm(v, 100);
        v.cancel_markup(id, cx);
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    view.update(cx, |v, cx| {
        let reopened = v.attaching.markup.as_ref().unwrap().editor_id;
        v.markup_saved(100, Ok(saved("stale")), cx);
        assert_eq!(v.attaching.markup.as_ref().unwrap().editor_id, reopened);
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("original"))
        );
        assert!(v.attaching.saving_markup.is_none());
    });
}

#[ev_gui::test]
async fn removed_target_refuses_completion_and_preserves_search(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    start_search(&view, cx);
    let key = open_pending(&view, cx).await;
    view.update(cx, |v, cx| {
        arm(v, 100);
        v.remove_attachment(key, cx);
        v.markup_saved(100, Ok(saved("orphan")), cx);
        assert_eq!(v.attaching.pending.len(), 2);
        assert!(v.attaching.markup.is_some());
        assert!(v.attaching.preview.is_some());
        assert!(
            !v.attaching
                .pending
                .iter()
                .any(|p| p.state == Upload::Ready(attachment("orphan")))
        );
    });
    assert_search(&view, cx);
}

#[ev_gui::test]
async fn sent_image_annotation_creates_a_copy(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    let original = attachment("sent-original");
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let key = super::super::Key::top(0, 0);
            v.preview_transcript_attachment(&original, key, window, cx);
        });
    });
    wait_for(&view, cx, |v| {
        v.attaching
            .preview
            .as_ref()
            .is_some_and(|p| p.source.is_some())
    })
    .await;
    view.update(cx, |v, cx| {
        assert!(v.attaching.markup.as_ref().unwrap().target.is_none());
        arm(v, 100);
        v.markup_saved(100, Ok(saved("copy")), cx);
        assert_eq!(v.attaching.pending.len(), 1);
        assert_eq!(
            v.attaching.pending[0].state,
            Upload::Ready(attachment("copy"))
        );
    });
    assert_eq!(original.reference, "sent-original");
    request(
        &requests,
        "GET /v1/sessions/annotation-session/blobs/sent-original HTTP/1.1",
    );
}

#[ev_gui::test]
async fn viewing_an_image_is_not_work_until_it_is_marked(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    let original = attachment("sent-original");
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let key = super::super::Key::top(0, 0);
            v.preview_transcript_attachment(&original, key, window, cx);
        });
    });
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    // ready to draw, but quitting or closing loses nothing yet.
    view.read_with(cx, |v, cx| {
        assert!(!v.has_image_edit(cx));
        assert!(!v.has_local_work(cx));
    });
    stroke(cx);
    view.read_with(cx, |v, cx| {
        assert!(v.has_image_edit(cx));
        assert!(v.has_local_work(cx));
    });
    click(cx, "annotation-Cancel");
    view.read_with(cx, |v, cx| assert!(!v.has_local_work(cx)));
}

#[ev_gui::test]
async fn markup_blocks_send_queue_take_and_slash_without_touching_draft(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    open_pending(&view, cx).await;
    for (text, queue, take) in [
        ("draft", false, false),
        ("draft", true, false),
        ("draft", false, true),
        ("/plan", false, true),
    ] {
        view.update(cx, |v, cx| {
            v.set_box(text, cx);
            if text.starts_with('/') {
                assert!(
                    v.slash
                        .items
                        .as_ref()
                        .is_some_and(|items| !items.is_empty())
                );
            }
            v.send(queue, take, cx);
            assert_eq!(v.editor.read(cx).text(), text);
            assert_eq!(v.sending, vec![]);
            assert!(v.submitting.is_none());
            assert!(v.confirm.is_none());
            assert!(v.notice.as_ref().unwrap().contains("annotation"));
            assert_eq!(v.attaching.pending.len(), 3);
            assert!(v.attaching.ready().is_err());
        });
    }
}

#[ev_gui::test]
async fn composer_focus_request_keeps_keys_in_the_visible_annotation(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    view.update(cx, |v, cx| v.set_box("draft", cx));
    open_pending(&view, cx).await;
    cx.update(|window, cx| view.read(cx).focus_box(window, cx));
    cx.simulate_keystrokes("r");
    view.read_with(cx, |v, cx| assert_eq!(v.editor.read(cx).text(), "draft"));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |v, _| assert!(v.attaching.markup.is_none()));
}

#[ev_gui::test]
async fn child_mouse_moves_reuse_the_transcript_pane(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    open_pending(&view, cx).await;
    cx.run_until_parked();
    let before = view.read_with(cx, |v, cx| v.panes.transcript_renders(cx));
    stroke(cx);
    let after = view.read_with(cx, |v, cx| v.panes.transcript_renders(cx));
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    let (_, bytes) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_marked(&bytes);
    assert_eq!(
        after, before,
        "a real nonempty stroke must not rebuild the parent transcript"
    );
}

#[ev_gui::test]
async fn remote_child_source_saves_to_the_displaying_parent(cx: &mut TestAppContext) {
    let (parent, parent_requests) = server(false);
    let (remote, remote_requests) = server(false);
    let (view, cx) = setup(cx, parent);
    let original = attachment("remote-original");
    view.update(cx, |v, _| {
        v.clients.borrow_mut().insert("remote".into(), remote);
        v.children.insert(
            (0, 0),
            crate::subagent::Child::new("remote".into(), "child-session".into()),
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.preview_transcript_attachment(
                &original,
                super::super::Key {
                    call: Some((0, 0)),
                    entry: 0,
                    item: 0,
                },
                window,
                cx,
            );
        });
    });
    wait_for(&view, cx, |v| {
        v.attaching
            .preview
            .as_ref()
            .is_some_and(|p| p.source.is_some())
    })
    .await;
    request(
        &remote_requests,
        "GET /v1/sessions/child-session/blobs/remote-original HTTP/1.1",
    );
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    let (_, bytes) = request(
        &parent_requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_marked(&bytes);
    assert!(
        !remote_requests
            .try_iter()
            .any(|(head, _)| head.starts_with("POST "))
    );
    view.read_with(cx, |v, _| {
        assert_eq!(v.attaching.pending.len(), 1);
        assert_eq!(
            v.attaching.pending[0].state,
            Upload::Ready(attachment("annotated"))
        );
    });
    assert_eq!(original.reference, "remote-original");
}

#[ev_gui::test]
async fn integrated_overlay_tracks_the_viewport_after_resize(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    open_pending(&view, cx).await;
    for (width, height) in [(1200., 800.), (900., 600.), (400., 500.)] {
        cx.simulate_resize(ev_gui::size(px(width), px(height)));
        cx.run_until_parked();
        let overlay = cx.debug_bounds("preview").unwrap();
        assert_eq!(overlay.origin, point(px(0.), px(0.)));
        assert_eq!(overlay.size, ev_gui::size(px(width), px(height)));
        let done = cx.debug_bounds("annotation-Apply").unwrap();
        assert!(overlay.contains(&done.origin) && done.bottom() <= overlay.bottom());
        let cancel = cx.debug_bounds("annotation-Cancel").unwrap();
        assert!(overlay.contains(&cancel.origin) && cancel.bottom() <= overlay.bottom());
    }
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    let (_, bytes) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_marked(&bytes);
}

fn start_search(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.bind_keys(crate::editor::bindings()));
    cx.update(|window, cx| view.update(cx, |v, cx| v.start_feed_search(window, cx)));
    cx.simulate_keystrokes("needle");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_search(view, cx);
}

fn assert_search(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.read_with(cx, |v, cx| {
        let search = v.feed_search.as_ref().expect("search must survive");
        assert_eq!(search.editor.read(cx).text(), "needle");
        assert!(
            !search.editing,
            "annotation must not reopen the query editor"
        );
    });
}

#[ev_gui::test]
async fn cancel_annotation_preserves_search_and_closes_preview(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    start_search(&view, cx);
    open_pending(&view, cx).await;
    click(cx, "annotation-Cancel");
    assert_search(&view, cx);
    view.read_with(cx, |v, _| {
        assert!(v.attaching.markup.is_none());
        assert!(v.attaching.preview.is_none());
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("original"))
        );
    });
}

#[ev_gui::test]
async fn done_annotation_leaves_search_and_exposes_attachment(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    start_search(&view, cx);
    open_pending(&view, cx).await;
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    view.read_with(cx, |v, _| {
        assert!(v.feed_search.is_none());
        assert!(v.attaching.preview.is_none());
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("annotated"))
        );
    });
}

#[ev_gui::test]
async fn failed_annotation_preserves_search_and_preview(cx: &mut TestAppContext) {
    let (client, _requests) = server(true);
    let (view, cx) = setup(cx, client);
    start_search(&view, cx);
    let key = open_pending(&view, cx).await;
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.saving_markup.is_none()).await;
    assert_search(&view, cx);
    view.read_with(cx, |v, _| {
        assert!(v.attaching.markup.is_some());
        assert_eq!(v.attaching.preview.as_ref().unwrap().target, Some(key));
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("original"))
        );
    });
}

async fn annotation_blocks_pane_entrypoints(cx: &mut TestAppContext, searching: bool) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    if searching {
        start_search(&view, cx);
    }
    let key = open_pending(&view, cx).await;
    for entrypoint in 0..5 {
        let inspector_open = cx.read(|cx| crate::layout::Panes::of(cx).inspector_open);
        let explorer_files = view.read_with(cx, |v, _| v.exploring.files);
        cx.update(|window, cx| {
            view.update(cx, |v, cx| match entrypoint {
                0 => v.start_feed_search(window, cx),
                1 => v.find_feed(&super::super::FindFeed, window, cx),
                2 => v.toggle_explorer(window, cx),
                3 => v.toggle_changes(window, cx),
                _ => v.focus_box(window, cx),
            });
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.feed_search.is_some(), searching);
            assert!(!v.files.visible);
            assert!(!v.changing.open);
            assert_eq!(v.exploring.files, explorer_files);
        });
        assert_eq!(
            cx.read(|cx| crate::layout::Panes::of(cx).inspector_open),
            inspector_open
        );
        if searching {
            assert_search(&view, cx);
        }
        // Escape must reach the visible annotation, not a hidden search or pane.
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, _| assert!(v.attaching.markup.is_none()));
        assert_eq!(
            view.read_with(cx, |v, _| v.feed_search.is_some()),
            searching
        );
        cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
        wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    }
}

#[ev_gui::test]
async fn markup_blocks_direct_pane_entrypoints_without_search(cx: &mut TestAppContext) {
    annotation_blocks_pane_entrypoints(cx, false).await;
}

#[ev_gui::test]
async fn markup_blocks_direct_pane_entrypoints_with_search(cx: &mut TestAppContext) {
    annotation_blocks_pane_entrypoints(cx, true).await;
}

#[ev_gui::test]
fn annotation_copy_preserves_restored_and_interrupted_attachments(cx: &mut TestAppContext) {
    let (view, cx) = setup(
        cx,
        ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test"),
    );
    view.update(cx, |v, cx| {
        v.attaching.restore(&[attachment("restored")]);
        let (prepared, bytes, copy) = saved("copy");
        assert!(v.commit_markup(None, &prepared, bytes, copy, cx));
        assert_eq!(v.attaching.pending.len(), 2);
        assert_eq!(
            v.attaching.pending[0].state,
            Upload::Ready(attachment("restored"))
        );
        assert_ne!(v.attaching.pending[0].key, v.attaching.pending[1].key);
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("copy"))
        );
        v.attaching.pending.clear();
        v.attaching.restore_interrupted(&["interrupted.png".into()]);
        let (prepared, bytes, copy) = saved("copy");
        assert!(v.commit_markup(None, &prepared, bytes, copy, cx));
        assert_eq!(v.attaching.pending.len(), 2);
        assert!(matches!(v.attaching.pending[0].state, Upload::Failed(_)));
        assert_ne!(v.attaching.pending[0].key, v.attaching.pending[1].key);
        assert_eq!(
            v.attaching.pending[1].state,
            Upload::Ready(attachment("copy"))
        );
    });
}

#[ev_gui::test]
async fn decoded_upload_becomes_editable_without_reopening(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    let key = view.update(cx, |v, _| {
        v.restore_attachments(&[attachment("uploading")]);
        v.attaching.pending[0].key
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.preview_pending(key, window, cx);
            v.attaching.pending[0].state = Upload::Uploading(50);
        });
    });
    wait_for(&view, cx, |v| {
        v.attaching
            .preview
            .as_ref()
            .is_some_and(|p| p.source.is_some())
    })
    .await;
    view.read_with(cx, |v, _| assert!(v.attaching.markup.is_none()));
    let source = view.read_with(cx, |v, _| {
        v.attaching
            .preview
            .as_ref()
            .unwrap()
            .source
            .clone()
            .unwrap()
    });
    view.update(cx, |v, cx| {
        v.attaching.pending[0].state = Upload::Ready(attachment("uploaded"));
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(
            v.attaching.markup.is_some(),
            "ready upload must gain tools without reopening"
        );
        assert!(Arc::ptr_eq(
            v.attaching
                .preview
                .as_ref()
                .unwrap()
                .source
                .as_ref()
                .unwrap(),
            &source
        ));
    });
    assert!(cx.debug_bounds("annotation-sheet").is_some());
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.preview.is_none()).await;
}

#[ev_gui::test]
async fn initial_annotation_apply_stays_local_and_submits_marked_bytes(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let dir = std::env::temp_dir().join(format!("ev-annotation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("local.png");
    std::fs::write(&path, png()).unwrap();
    view.update(cx, |v, cx| v.attach_paths(std::slice::from_ref(&path), cx));
    wait_for(&view, cx, |v| v.attaching.pending[0].state == Upload::Local).await;
    let key = view.read_with(cx, |v, _| v.attaching.pending[0].key);
    for _ in 0..2 {
        cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
        wait_for(&view, cx, |v| {
            v.attaching
                .preview
                .as_ref()
                .is_some_and(|p| p.source.is_some())
        })
        .await;
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("annotation-sheet").is_some(),
            "local preview must have shared tools"
        );
        stroke(cx);
        click(cx, "annotation-Apply");
        wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
        view.read_with(cx, |v, _| {
            assert_eq!(v.attaching.pending[0].state, Upload::Local);
            let images = v.initial_images().unwrap();
            assert_eq!(images[0].key, key);
            assert_eq!(images[0].name, "local.png");
            assert_marked(&images[0].prepared.bytes);
        });
    }
    assert!(
        !requests.try_iter().any(|(head, _)| head.contains("/blobs")),
        "local edits must not fetch or upload blobs"
    );
    let before = view.read_with(cx, |v, _| {
        v.initial_images().unwrap()[0].prepared.bytes.clone()
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    stroke(cx);
    click(cx, "annotation-Cancel");
    cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    view.update(cx, |v, cx| {
        arm(v, 100);
        v.initial.as_mut().unwrap().frozen.insert(key);
        let (prepared, bytes, _) = saved("unused");
        v.markup_saved(100, Ok((prepared.clone(), bytes.clone(), None)), cx);
        assert!(!v.markup_target_ready(Some(key)));
        v.initial.as_mut().unwrap().frozen.clear();
        v.initial.as_mut().unwrap().pending = true;
        assert!(!v.commit_markup(Some(key), &prepared, bytes.clone(), None, cx));
        v.initial.as_mut().unwrap().pending = false;
        let id = v.attaching.markup.as_ref().unwrap().editor_id;
        v.cancel_markup(id, cx);
        assert_eq!(v.initial_images().unwrap()[0].prepared.bytes, before);
        v.remove_attachment(key, cx);
        assert!(!v.commit_markup(Some(key), &prepared, bytes.clone(), None, cx));
        v.initial = None;
        assert!(!v.commit_markup(Some(key), &prepared, bytes, None, cx));
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// White sheet, red stroke: what a canvas export must look like.
fn assert_canvas(bytes: &[u8], dimensions: (u32, u32)) {
    assert_eq!(image::guess_format(bytes).unwrap(), image::ImageFormat::Png);
    let pixels = image::load_from_memory(bytes).unwrap().to_rgba8();
    assert_eq!(pixels.dimensions(), dimensions);
    assert_eq!(
        pixels.get_pixel(0, 0),
        &image::Rgba([255, 255, 255, 255]),
        "a canvas starts as a white sheet"
    );
    let marked = pixels
        .pixels()
        .filter(|p| p[0] > p[1].saturating_add(40) && p[0] > p[2].saturating_add(40))
        .count();
    assert!(marked > 100, "the drawn stroke must reach the export");
}

#[ev_gui::test]
async fn pencil_opens_a_canvas_chip_and_cancel_leaves_nothing(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    click(cx, "composer-draw");
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let pending = &v.attaching.pending[0];
        assert_eq!(pending.name, "Canvas 1");
        assert!(pending.canvas);
        assert_eq!(pending.state, Upload::Local);
        let preview = v.attaching.preview.as_ref().expect("canvas open");
        assert_eq!(preview.target, Some(pending.key));
        assert_eq!((preview.width, preview.height), (2048, 1360));
        assert!(
            v.attaching.ready().is_err(),
            "an unsaved canvas cannot be sent"
        );
        // an empty sheet loses nothing, so closing it is not work.
        assert!(!v.has_image_edit(cx));
    });
    assert!(cx.debug_bounds("annotation-editor").is_some());
    click(cx, "annotation-Cancel");
    view.read_with(cx, |v, _| {
        assert!(v.attaching.pending.is_empty(), "cancel drops the chip");
        assert!(v.attaching.preview.is_none());
        assert!(v.attaching.markup.is_none());
    });
    assert!(
        !requests
            .try_iter()
            .any(|(head, _)| head.starts_with("POST "))
    );
}

#[ev_gui::test]
async fn applying_a_canvas_uploads_the_drawn_sheet(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    click(cx, "composer-draw");
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    cx.run_until_parked();
    let dimensions = view.read_with(cx, |v, _| {
        let preview = v.attaching.preview.as_ref().unwrap();
        (preview.width, preview.height)
    });
    click(cx, "annotation-Rectangle");
    stroke(cx);
    view.read_with(cx, |v, cx| assert!(v.has_image_edit(cx)));
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    let (_, bytes) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_canvas(&bytes, dimensions);
    view.read_with(cx, |v, _| {
        let pending = &v.attaching.pending[0];
        assert!(matches!(pending.state, Upload::Ready(_)), "apply saves it");
        assert!(pending.canvas, "the chip stays the same drawing");
        assert!(v.attaching.preview.is_none());
    });
}

#[ev_gui::test]
async fn new_session_canvas_stays_local_until_the_session_exists(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    click(cx, "composer-draw");
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    cx.run_until_parked();
    click(cx, "annotation-Arrow");
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    view.read_with(cx, |v, _| {
        assert_eq!(v.attaching.pending[0].state, Upload::Local);
        let images = v.initial_images().unwrap();
        assert_eq!(images[0].name, "Canvas 1");
        assert_canvas(&images[0].prepared.bytes, (2048, 1360));
    });
    assert!(
        !requests.try_iter().any(|(head, _)| head.contains("/blobs")),
        "a new session uploads its canvas with the session, not before"
    );
}

#[ev_gui::test]
async fn closing_a_canvas_keeps_the_drawing(cx: &mut TestAppContext) {
    let (client, requests) = server(false);
    let (view, cx) = setup(cx, client);
    click(cx, "composer-draw");
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    cx.run_until_parked();
    let dimensions = view.read_with(cx, |v, _| {
        let preview = v.attaching.preview.as_ref().unwrap();
        (preview.width, preview.height)
    });
    click(cx, "annotation-Rectangle");
    stroke(cx);
    // clicking the dimmed backdrop is a close, not a discard: the sheet is
    // the only copy of the drawing.
    let scrim = cx.debug_bounds("preview").unwrap();
    cx.simulate_click(
        scrim.origin + point(px(4.), px(4.)),
        ev_gui::Modifiers::default(),
    );
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    let (_, bytes) = request(
        &requests,
        "POST /v1/sessions/annotation-session/blobs HTTP/1.1",
    );
    assert_canvas(&bytes, dimensions);
    view.read_with(cx, |v, _| {
        assert!(matches!(v.attaching.pending[0].state, Upload::Ready(_)));
        assert!(v.attaching.pending[0].applied);
    });
}

#[ev_gui::test]
async fn reopening_a_saved_canvas_and_closing_keeps_the_attachment(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = setup(cx, client);
    click(cx, "composer-draw");
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    cx.run_until_parked();
    click(cx, "annotation-Rectangle");
    stroke(cx);
    click(cx, "annotation-Apply");
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    let key = view.read_with(cx, |v, _| v.attaching.pending[0].key);
    // the saved chip is an attachment now: opening it again and closing the
    // sheet must not take it out of the message.
    cx.update(|window, cx| view.update(cx, |v, cx| v.preview_pending(key, window, cx)));
    wait_for(&view, cx, |v| v.attaching.markup.is_some()).await;
    cx.run_until_parked();
    let scrim = cx.debug_bounds("preview").unwrap();
    cx.simulate_click(
        scrim.origin + point(px(4.), px(4.)),
        ev_gui::Modifiers::default(),
    );
    wait_for(&view, cx, |v| v.attaching.markup.is_none()).await;
    view.read_with(cx, |v, _| {
        assert_eq!(v.attaching.pending.len(), 1, "the drawing stays attached");
        assert!(v.attaching.pending[0].applied);
        assert!(v.attaching.ready().is_ok(), "and the message can go");
    });
}

#[ev_gui::test]
fn a_blank_canvas_never_leaves_as_an_attachment(cx: &mut TestAppContext) {
    let (client, _requests) = server(false);
    let (view, cx) = cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
    view.update(cx, |v, _| {
        let (prepared, bytes, _) = saved("blank");
        v.attaching.add_canvas("Canvas 1".into(), prepared, bytes);
        assert!(
            v.initial_images().is_err(),
            "a canvas without Apply holds a blank sheet, not a message"
        );
        assert!(
            v.attaching.ready().is_err(),
            "an unsaved canvas cannot ride along with a message"
        );
    });
}

fn blank_canvas() -> Canvas {
    let source = Arc::new(Source::blank(80, 60));
    let bytes = source.export(&[]).unwrap();
    Canvas {
        image: images::texture(source.pixels.clone()),
        prepared: Arc::new(images::prepare(&bytes).unwrap()),
        source,
    }
}

#[ev_gui::test]
fn canvas_completion_cannot_append_after_initial_freeze(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
    view.update(cx, |v, cx| {
        let request = v.begin_canvas().unwrap();
        v.prepare_empty(&[], cx);
        v.canvas_ready(&request, Ok(blank_canvas()), cx);
        assert!(
            v.attaching.pending.is_empty(),
            "frozen input must not gain a blank canvas"
        );
        assert!(v.attaching.preview.is_none());
    });
}

#[ev_gui::test]
fn canvas_completion_cannot_replace_initial_preparation_notice(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
    view.update(cx, |v, cx| {
        let request = v.begin_canvas().unwrap();
        v.prepare_empty(&[], cx);
        let notice = v.notice.clone();
        v.canvas_ready(&request, Err("old build failed".into()), cx);
        assert_eq!(
            v.notice, notice,
            "stale errors must not replace the new notice"
        );
    });
}

#[ev_gui::test]
fn canvas_completion_cannot_open_over_hidden_composer(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = setup(cx, client);
    view.update(cx, |v, cx| {
        let request = v.begin_canvas().unwrap();
        v.changing.open = true;
        v.canvas_ready(&request, Ok(blank_canvas()), cx);
        assert!(
            v.attaching.pending.is_empty(),
            "hidden composer must not gain a canvas"
        );
        assert!(v.attaching.preview.is_none());
    });
}

fn other_preview(v: &mut SessionView, cx: &mut Context<SessionView>) {
    let canvas = blank_canvas();
    v.open_preview(
        super::super::attaching::Preview {
            name: "Other image".into(),
            size: 0,
            width: 80,
            height: 60,
            image: Some(canvas.image),
            thumb: None,
            id: 0,
            source: Some(canvas.source),
            target: None,
            error: None,
        },
        cx,
    );
}

#[ev_gui::test]
fn canvas_completion_rechecks_origin_preview_intent_and_admission(cx: &mut TestAppContext) {
    for state in [
        "pending",
        "bound",
        "prepared bound",
        "machine",
        "endpoint",
        "preview",
        "closed preview",
        "hidden",
        "fork",
        "closed",
        "submitting",
        "markup",
    ] {
        for error in [false, true] {
            let client =
                ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
            let (view, cx) =
                cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
            view.update(cx, |v, cx| {
                if state == "markup" {
                    v.initial = None;
                }
                let request = v.begin_canvas().unwrap();
                match state {
                    "pending" => v.initial.as_mut().unwrap().pending = true,
                    "bound" | "prepared bound" => {
                        if state == "prepared bound" {
                            v.prepare_empty(&[], cx);
                        }
                        // simulate bind_empty's identity transition without starting a live follow.
                        v.id = "real-session".into();
                        v.initial = None;
                    }
                    "machine" => v.machine = "other".into(),
                    "endpoint" => {
                        v.client = ev_client::Client::new(
                            ev_client::Endpoint::Tcp("127.0.0.1:2".into()),
                            "test",
                        );
                    }
                    "preview" => other_preview(v, cx),
                    "closed preview" => {
                        other_preview(v, cx);
                        v.attaching.free_preview(cx);
                    }
                    "hidden" => v.changing.open = true,
                    "fork" => v.restore_fork_composer(
                        super::super::fork_composer::Saved {
                            seq: 1,
                            prompt: String::new(),
                            attachments: Vec::new(),
                            identity: None,
                            draft: None,
                        },
                        cx,
                    ),
                    "closed" => v.transcript.state.closed = true,
                    "submitting" => v.submitting = Some(1),
                    "markup" => {
                        other_preview(v, cx);
                        v.start_markup(cx);
                        assert!(v.attaching.markup.is_some());
                    }
                    _ => unreachable!(),
                }
                let preview = v.attaching.preview.as_ref().map(|p| p.id);
                v.notice = Some("new notice".into());
                let built = if error {
                    Err("old error".into())
                } else {
                    Ok(blank_canvas())
                };
                v.canvas_ready(&request, built, cx);
                assert!(v.attaching.pending.is_empty(), "{state}, error={error}");
                assert_eq!(
                    v.attaching.preview.as_ref().map(|p| p.id),
                    preview,
                    "{state}, error={error}"
                );
                assert_eq!(
                    v.notice.as_deref(),
                    Some("new notice"),
                    "{state}, error={error}"
                );
                assert!(v.attaching.building.is_none());
                assert_eq!(
                    v.begin_canvas().is_some(),
                    matches!(
                        state,
                        "bound" | "prepared bound" | "machine" | "endpoint" | "closed preview"
                    ),
                    "{state} admission"
                );
            });
        }
    }
}

#[ev_gui::test]
fn old_canvas_completion_cannot_cancel_a_new_request(cx: &mut TestAppContext) {
    for error in [false, true] {
        let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
        let (view, cx) = cx.add_window_view(|_, cx| SessionView::empty("local".into(), client, cx));
        view.update(cx, |v, cx| {
            let old = v.begin_canvas().unwrap();
            assert!(v.begin_canvas().is_none(), "only one build at a time");
            v.prepare_empty(&[], cx);
            assert!(v.attaching.building.is_none());
            // submission failed, so the same initial composer admits a new build.
            v.initial.as_mut().unwrap().pending = false;
            let new = v.begin_canvas().unwrap();
            assert_ne!(old.token, new.token);
            v.notice = Some("new notice".into());
            let built = if error {
                Err("old error".into())
            } else {
                Ok(blank_canvas())
            };
            v.canvas_ready(&old, built, cx);
            assert_eq!(v.attaching.building, Some(new.token));
            assert_eq!(v.notice.as_deref(), Some("new notice"));
            assert!(v.attaching.pending.is_empty());
            assert!(v.attaching.preview.is_none());
            v.canvas_ready(&new, Ok(blank_canvas()), cx);
            assert!(v.attaching.building.is_none());
            assert_eq!(v.attaching.pending.len(), 1);
            assert!(v.attaching.preview.is_some());
        });
    }
}

#[ev_gui::test]
fn current_canvas_error_clears_its_request_and_reports_failure(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = setup(cx, client);
    view.update(cx, |v, cx| {
        let request = v.begin_canvas().unwrap();
        v.canvas_ready(&request, Err("build failed".into()), cx);
        assert!(v.attaching.building.is_none());
        assert_eq!(
            v.notice.as_deref(),
            Some("Could not start a canvas: build failed")
        );
        assert!(v.attaching.pending.is_empty());
        assert!(v.attaching.preview.is_none());
        assert!(v.begin_canvas().is_some(), "failure allows retry");
    });
}

struct CanvasIcon(Arc<ev_gui::RenderImage>);

impl ev_gui::Render for CanvasIcon {
    fn render(
        &mut self,
        _: &mut ev_gui::Window,
        _: &mut Context<Self>,
    ) -> impl ev_gui::IntoElement {
        ev_gui::img(self.0.clone()).size(px(32.))
    }
}

#[ev_gui::test]
fn applying_a_local_canvas_retires_its_painted_placeholder(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let view = cx.new(|cx| SessionView::empty("local".into(), client, cx));
    let (blank, bytes, _) = saved("blank");
    let key = view.update(cx, |v, _| {
        v.initial = None;
        v.id = "existing".into();
        v.attaching
            .add_canvas("Canvas 1".into(), blank.clone(), bytes)
    });
    let (probe, cx) = cx.add_window_view(|_, _| CanvasIcon(blank.thumb.icon.clone()));
    cx.update(|window, cx| window.draw(cx).clear());
    let notifications = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = notifications.clone();
    let _observe = cx.update(|_, cx| cx.observe(&probe, move |_, _| count.set(count.get() + 1)));
    let (prepared, bytes, attachment) = saved("drawn");
    view.update(cx, |v, cx| {
        assert!(v.commit_markup(Some(key), &prepared, bytes, attachment, cx));
    });
    cx.run_until_parked();
    assert!(
        notifications.get() > 0,
        "retiring the old atlas image must invalidate its painted view"
    );

    // a ready thumbnail is still cache-owned; another Apply must not retire it.
    probe.update(cx, |probe, cx| {
        probe.0 = prepared.thumb.icon.clone();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let before = notifications.get();
    let (prepared, bytes, attachment) = saved("redrawn");
    view.update(cx, |v, cx| {
        assert!(v.commit_markup(Some(key), &prepared, bytes, attachment, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        notifications.get(),
        before,
        "ready thumbnails remain owned by the attachment cache"
    );
}
