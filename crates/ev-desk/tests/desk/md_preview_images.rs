//! Workspace-relative raster images in the native Desk preview.

use crate::common::{self, Rig};
use crate::md_preview::{shown, toggle};

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use ev_desk::app::{Desk, Setup};
use ev_draw::geom::Point;
use ev_draw::image::ImageKey;
use ev_host::{Command, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind};
use ev_live::{
    Batch, BoxFuture, DocumentImageRequest, FileContent, FileReadError, RequestError, SaveError,
    SessionKey, Source,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const RETRY: u64 = ev_ui::LINK | (19 << 32);
type Requests = Arc<Mutex<Vec<DocumentImageRequest>>>;
type Held = (&'static str, oneshot::Receiver<Arc<[u8]>>);
type HeldSave = (SessionKey, oneshot::Receiver<()>);
type Registration = Arc<Mutex<(ev_live::DirectoryRoute, u32)>>;

struct ImageSource {
    journal: common::Fixture,
    requests: Requests,
    held: Mutex<Vec<Held>>,
    text: String,
    save: Mutex<Option<HeldSave>>,
    registration: Option<Registration>,
}

impl Source for ImageSource {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: tokio::sync::mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        self.journal.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.journal.watch(cancel, out)
    }

    fn directory_route(&self, _: &str) -> Option<ev_live::DirectoryRoute> {
        self.registration
            .as_ref()
            .map(|route| route.lock().unwrap().0.clone())
    }

    fn list_dir(
        &self,
        _: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<ev_live::DirectoryListing, RequestError>> {
        Box::pin(async move {
            Ok(ev_live::DirectoryListing {
                path,
                entries: vec![ev_protocol::FileEntry {
                    name: "plot.png".into(),
                    directory: false,
                    git_status: String::new(),
                }],
                truncated: false,
                git_deferred: false,
            })
        })
    }

    fn read_file(
        &self,
        _session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<FileContent, FileReadError>> {
        let text = self.text.clone();
        Box::pin(async move {
            Ok(FileContent {
                path,
                content: text,
                version: "v1".into(),
                git_head: None,
            })
        })
    }

    fn save_file(
        &self,
        session: SessionKey,
        file: FileContent,
    ) -> BoxFuture<'static, Result<FileContent, SaveError>> {
        let (expected, saved) = self.save.lock().unwrap().take().expect("held save");
        assert_eq!(session, expected);
        Box::pin(async move {
            saved.await.expect("acknowledged save");
            Ok(FileContent {
                version: "v2".into(),
                ..file
            })
        })
    }

    fn document_image(
        &self,
        request: DocumentImageRequest,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        let held = {
            let mut held = self.held.lock().unwrap();
            held.iter()
                .position(|(path, _)| *path == request.path.as_ref())
                .map(|at| held.swap_remove(at).1)
        };
        let width = self
            .registration
            .as_ref()
            .map(|route| route.lock().unwrap().1);
        let requests = Arc::clone(&self.requests);
        Box::pin(async move {
            let result = {
                let mut requests = requests.lock().unwrap();
                let result = match request.session.machine.as_ref() {
                    "alpha" if let Some(width) = width => Ok((width, 40)),
                    "alpha" if requests.is_empty() => Err(RequestError::new("Image is missing")),
                    "alpha" => Ok((60, 30)),
                    "beta" => Ok((100, 40)),
                    _ => Err(RequestError::new("Unknown machine")),
                };
                requests.push(request);
                result
            };
            if let Some(held) = held {
                return held
                    .await
                    .map_err(|_| RequestError::new("Test image was dropped"));
            }
            result.map(|(w, h)| common::png(w, h).into())
        })
    }
}

fn alpha_request(path: &str) -> DocumentImageRequest {
    DocumentImageRequest {
        session: SessionKey::new("alpha", "fixture"),
        root: Arc::from("/w"),
        document: Arc::from("docs/guide.md"),
        path: Arc::from(path),
    }
}

fn image_rig(request: &DocumentImageRequest, text: String, held: Vec<Held>) -> (Rig, Requests) {
    image_rig_with_save(request, text, held, None, false)
}

fn image_rig_with_save(
    request: &DocumentImageRequest,
    text: String,
    held: Vec<Held>,
    save: Option<HeldSave>,
    restore_editor: bool,
) -> (Rig, Requests) {
    image_rig_with_answer(request, text, held, save, restore_editor, "there")
}

fn image_rig_with_answer(
    request: &DocumentImageRequest,
    text: String,
    held: Vec<Held>,
    save: Option<HeldSave>,
    restore_editor: bool,
    answer: &str,
) -> (Rig, Requests) {
    let requests = Requests::default();
    let mut setup = Setup::new(Arc::new(ImageSource {
        journal: common::Fixture::parse(&common::journal_titled("Images", &[("hi", answer)])),
        requests: Arc::clone(&requests),
        held: Mutex::new(held),
        text,
        save: Mutex::new(save),
        registration: None,
    }));
    setup.open = vec![request.session.clone()];
    if restore_editor {
        setup
            .restored
            .files
            .push(ev_desk::record::workbench::OpenFile {
                session: ev_desk::record::workbench::SessionKey(
                    request.session.machine.to_string(),
                    request.session.id.to_string(),
                ),
                root: request.root.to_string(),
                path: request.document.to_string(),
                line: 0,
                shown: true,
                extra: BTreeMap::new(),
            });
    }
    let firehose = Arc::new(ev_live::Firehose::new(common::calm()));
    (Rig::with_setup(setup, firehose), requests)
}

fn open_preview(rig: &mut Rig, request: &DocumentImageRequest) {
    rig.settle("the original session and workspace are known", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.key() == &request.session && feed.snapshot().facts.cwd == request.root
        })
    });
    rig.desk().open_file(&request.document, 0);
    rig.settle("the editor has the document", |desk| {
        desk.shown_file_tab_mut().is_some_and(|tab| {
            tab.session() == &request.session
                && *tab.host.phase() == ev_desk::document::Phase::Ready
        })
    });
    toggle(rig);
    shown(rig);
}

fn point_of_retry(desk: &Desk) -> Option<Point> {
    let surface = desk.shown_preview()?.view.surface();
    let viewport = surface.shown_viewport();
    surface.shown_rows().find_map(|row| {
        let chunk = row.chunk?;
        let mut y = 1.0;
        while y < chunk.size().h {
            let mut x = 1.0;
            while x < chunk.size().w {
                let point = Point::new(x, y);
                let window = Point::new(row.rect.x + x, row.rect.y + y);
                if viewport.contains(window) && chunk.hit(point) == Some(RETRY) {
                    return Some(window);
                }
                x += 4.0;
            }
            y += 4.0;
        }
        None
    })
}

fn drawn(desk: &Desk, (width, height): (f32, f32)) -> Option<ImageKey> {
    desk.shown_preview()?
        .view
        .surface()
        .shown_rows()
        .find_map(|row| {
            row.chunk?.images().iter().find_map(|image| {
                (image.rect.w.to_bits() == width.to_bits()
                    && image.rect.h.to_bits() == height.to_bits())
                .then_some(image.key)
            })
        })
}
fn image(rig: &mut Rig, size: (f32, f32), red: u8) -> ImageKey {
    rig.settle("the image paints in the preview", |desk| {
        drawn(desk, size).is_some()
    });
    let key = drawn(rig.desk(), size).expect("presented image");
    let pixels = rig.images.resolve(key).expect("decoded image");
    // The shared gradient uses red = x * 255 / width.
    assert_eq!(
        pixels.pixels().expect("headless pixels").data()[4..8],
        [red, 0, 90, 255]
    );
    key
}

#[test]
fn opening_workspace_png_and_jpeg_bypasses_the_text_editor() {
    for (path, bytes) in [
        ("shots/plot.png", common::png(60, 30)),
        ("shots/plot.JPEG", jpeg()),
    ] {
        let expected = alpha_request(path);
        let (send, receive) = oneshot::channel();
        send.send(bytes.into()).unwrap();
        let (mut rig, requests) = image_rig(&expected, String::new(), vec![(path, receive)]);
        rig.settle("the session workspace is present", |desk| {
            desk.feed()
                .is_some_and(|feed| feed.snapshot().facts.cwd == expected.root)
        });
        rig.desk().open_file_as(path, 0, true);
        assert!(
            rig.desk().preview().is_some(),
            "{path} must open as a picture"
        );
        rig.settle("the decoded picture is painted", |desk| {
            desk.preview_drawn().is_some()
        });
        assert!(rig.desk().shown_file_tab_mut().is_none());
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path.as_ref(), path);
        assert_eq!(requests[0].root, expected.root);
        assert_eq!(requests[0].session, expected.session);
    }
}

#[test]
fn queued_workspace_picture_cannot_read_the_replacement_registration() {
    use ev_draw::image::ImageState;
    use std::sync::mpsc;
    use std::time::Duration;

    let (old, retire_old) = ev_live::DirectoryRoute::staged();
    let (replacement, _retire_replacement) = ev_live::DirectoryRoute::staged();
    let registration = Arc::new(Mutex::new((old, 60)));
    let (mut rig, requests) = picture_entry_rig(false, Some(Arc::clone(&registration)));
    rig.settle("the session workspace is known", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().facts.cwd.as_ref() == "/w")
    });

    let (started, running) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    rig.images
        .request_isolated(ImageKey::of(b"held workspace preview worker"), move |_| {
            let _ = started.send(());
            let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(10));
            Err("test gate".into())
        })
        .unwrap();
    running.recv_timeout(Duration::from_secs(5)).unwrap();
    rig.desk().open_file("plot.png", 0);
    let key = rig.desk().preview_overview_key().expect("queued modal");
    assert!(matches!(rig.images.peek(key), ImageState::Pending { .. }));
    retire_old();
    *registration.lock().unwrap() = (replacement, 100);
    release.send(()).unwrap();

    let images = rig.images.clone();
    rig.settle("the old modal completes without a replacement read", |_| {
        matches!(
            images.peek(key),
            ImageState::Failed(_) | ImageState::Ready(_)
        )
    });
    assert!(
        requests.lock().unwrap().is_empty(),
        "old click reached the replacement"
    );
    assert!(
        matches!(images.peek(key), ImageState::Failed(why) if why.contains("connection changed"))
    );
    rig.desk().close_preview();
    rig.nudge();
    rig.pump(); // present the dismissal before clicking again
    rig.desk().open_file("plot.png", 0);
    assert!(
        rig.desk().preview().is_some(),
        "the current click opens a modal"
    );
    rig.settle("a current click draws the replacement image", |desk| {
        desk.preview_drawn().is_some()
    });
    let key = rig.desk().preview_overview_key().unwrap();
    assert_eq!(images.peek(key).size(), Some((100, 40)));
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[test]
fn files_picture_opens_without_its_conversation_tab() {
    for restored in [false, true] {
        let (registration, _retire) = ev_live::DirectoryRoute::staged();
        let (mut rig, requests) =
            picture_entry_rig(restored, Some(Arc::new(Mutex::new((registration, 60)))));
        if !restored {
            rig.settle("the session workspace is known", |desk| {
                desk.feed()
                    .is_some_and(|feed| feed.snapshot().facts.cwd.as_ref() == "/w")
            });
            rig.desk().show_files(&[]);
            rig.settle("Files has a listing", |desk| desk.listings_consumed() > 0);
            rig.desk().close_tab(0);
        }
        assert!(
            rig.desk().tabs().is_empty(),
            "conversation must not supply the root"
        );
        rig.settle("Files has a listing", |desk| desk.listings_consumed() > 0);
        rig.pump();
        let row = common::views::tree_node(&rig, "plot.png").expect("Files row");
        rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);
        rig.pump();
        assert!(
            rig.desk().preview().is_some(),
            "Files picture, restored={restored}"
        );
        rig.settle("the Files picture draws after its workspace read", |desk| {
            !requests.lock().unwrap().is_empty() && desk.preview_drawn().is_some()
        });
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].root.as_ref(), "/w");
        assert_eq!(requests[0].path.as_ref(), "plot.png");
    }
}

fn picture_entry_rig(restored: bool, registration: Option<Registration>) -> (Rig, Requests) {
    let request = alpha_request("plot.png");
    let requests = Requests::default();
    let mut setup = Setup::new(Arc::new(ImageSource {
        journal: common::Fixture::parse(&common::journal_titled("Images", &[("hi", "there")])),
        requests: Arc::clone(&requests),
        held: Mutex::default(),
        text: String::new(),
        save: Mutex::default(),
        registration,
    }));
    if restored {
        setup
            .restored
            .views
            .push(ev_desk::record::workbench::OpenView {
                session: ev_desk::record::workbench::SessionKey("alpha".into(), "fixture".into()),
                kind: "files".into(),
                root: request.root.to_string(),
                shown: true,
                extra: BTreeMap::new(),
            });
    } else {
        setup.open = vec![request.session];
    }
    let firehose = Arc::new(ev_live::Firehose::new(common::calm()));
    (Rig::with_setup(setup, firehose), requests)
}

#[test]
fn closing_a_direct_picture_releases_its_held_read() {
    let path = "shots/held.jpeg";
    let expected = alpha_request(path);
    let (send, receive) = oneshot::channel();
    let (mut rig, requests) = image_rig(&expected, String::new(), vec![(path, receive)]);
    rig.settle("the workspace is known", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().facts.cwd == expected.root)
    });
    rig.desk().open_file_as(path, 0, true);
    rig.settle("the preview issued its workspace read", |_| {
        !requests.lock().unwrap().is_empty()
    });
    rig.key(Key::Escape, Modifiers::NONE, ev_host::code::ESCAPE);
    rig.settle("closing the preview cancels the read", |desk| {
        desk.preview().is_none() && send.is_closed()
    });
}

#[test]
fn feed_png_and_jpeg_paint_inline_and_open_without_another_read() {
    use ev_desk::feed::hit::Hit;

    let expected = alpha_request("shots/first.png");
    let mut held = Vec::new();
    for (path, bytes) in [
        ("shots/first.png", common::png(42, 30)),
        ("shots/second.jpeg", jpeg()),
    ] {
        let (send, receive) = oneshot::channel();
        send.send(bytes.into()).unwrap();
        held.push((path, receive));
    }
    let (mut rig, requests) = image_rig_with_answer(
        &expected,
        String::new(),
        held,
        None,
        false,
        "![PNG diagram](./shots/first.png)\n\n![JPEG photo](shots/second.jpeg)\n\n![External alt](https://example.invalid/photo.jpeg)\n\n![Parent alt](../private.jpeg)",
    );
    let draws = |desk: &mut Desk| -> Vec<_> {
        let feed = desk.feed().unwrap();
        let surface = feed.view().surface();
        let clip = surface.shown_viewport();
        surface
            .shown_rows()
            .filter_map(|row| {
                let chunk = row.chunk?;
                let hit = chunk.hit_rect(Hit::WorkspaceRaster.id())?;
                let image = chunk.images().first()?;
                let point = Point::new(
                    row.rect.x + hit.x + hit.w / 2.0,
                    row.rect.y + hit.y + hit.h / 2.0,
                );
                clip.contains(point)
                    .then_some((point, image.key, image.rect.w))
            })
            .collect()
    };
    rig.settle("both workspace reads reach the source", |_| {
        requests.lock().unwrap().len() >= 2
    });
    rig.settle("both workspace pictures paint in the feed", |desk| {
        draws(desk).len() == 2
    });
    let images = draws(rig.desk());
    assert!((images[0].2 - 42.0).abs() < 0.1);
    assert!((images[1].2 - 60.0).abs() < 0.1);
    for (index, title) in ["PNG diagram", "JPEG photo"].into_iter().enumerate() {
        let (point, key, _) = draws(rig.desk())[index];
        assert!(rig.images.resolve(key).is_some());
        rig.click(point.x, point.y);
        assert_eq!(
            rig.desk().preview().map(|preview| preview.name.as_ref()),
            Some(title)
        );
        rig.settle("the inline image opens in the zoomable viewer", |desk| {
            desk.preview_drawn().is_some()
        });
        rig.key(Key::Escape, Modifiers::NONE, ev_host::code::ESCAPE);
        assert!(rig.desk().preview().is_none());
    }
    let requests = requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "remote paths and preview clicks must not issue reads"
    );
    assert!(
        requests
            .iter()
            .all(|request| request.root == expected.root && request.session == expected.session)
    );
}

#[test]
fn an_inlined_child_image_never_reads_the_parents_workspace() {
    use ev_desk::feed::view::FeedTab;
    use ev_live::RowBody;

    // Both machines have /w/plot.png, with different contents.
    let parent = "a".repeat(32);
    let (root, child) = crate::inline::parent(&parent, "beta");
    let key = SessionKey::new("beta", &child);
    let child_journal = crate::inline::child_journal(&parent, "![Child plot](plot.png)");
    let mut journal = common::Fixture::parse(&root);
    journal
        .children
        .insert(child, common::Fixture::parse(&child_journal).events);
    let (registration, _retire) = ev_live::DirectoryRoute::staged();
    let requests = Requests::default();
    let mut setup = Setup::new(Arc::new(ImageSource {
        journal,
        requests: Arc::clone(&requests),
        held: Mutex::default(),
        text: String::new(),
        save: Mutex::default(),
        registration: Some(Arc::new(Mutex::new((registration, 60)))),
    }));
    setup.open = vec![SessionKey::new("alpha", &parent)];
    let mut rig = Rig::with_setup(setup, Arc::new(ev_live::Firehose::new(common::calm())));
    rig.settle("parent journal is live", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().status == ev_live::Status::Live)
    });
    let (index, id) = common::screen::rows_where(&mut rig, |r| matches!(r, RowBody::Child(_)))[0];
    let before = FeedTab::raster_work_here();
    rig.desk().toggle_inline_child(index, id);
    rig.settle("child plot spliced into the parent feed", |desk| {
        desk.feed()
            .unwrap()
            .snapshot()
            .rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Text(b) if &*b.text == "Child plot"))
    });
    let (_, row) = common::screen::rows_where(
        &mut rig,
        |r| matches!(r, RowBody::Text(b) if &*b.text == "Child plot"),
    )[0];
    let shown = common::screen::painted(&mut rig, row);
    assert_eq!(
        FeedTab::raster_work_here(),
        before,
        "no parent path lookup or read"
    );
    assert!(requests.lock().unwrap().is_empty());
    assert!(shown.has("Child plot"));

    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(rig.desk().feed().unwrap().key(), &key);
    rig.settle("the child's own tab shows the image from beta", |desk| {
        desk.feed()
            .unwrap()
            .view()
            .surface()
            .shown_rows()
            .any(|row| {
                row.chunk.is_some_and(|chunk| {
                    chunk
                        .images()
                        .iter()
                        .any(|image| (image.rect.w - 100.0).abs() < 0.1)
                })
            })
    });
    let reads = requests.lock().unwrap();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].session, key);
    assert_eq!(&*reads[0].path, "plot.png");
}

#[test]
fn feed_image_paths_resolve_once_even_across_frames() {
    use ev_desk::feed::view::FeedTab;

    let before = FeedTab::raster_work_here();
    let (mut rig, requests) = image_rig_with_answer(
        &alpha_request("shots/first image.png"),
        String::new(),
        Vec::new(),
        None,
        false,
        "![External](https://example.invalid/p.png)\n\n![Local](./shots/first%20image.png?view#top)",
    );
    rig.settle("the sole workspace read reached the source", |_| {
        !requests.lock().unwrap().is_empty()
    });
    for _ in 0..3 {
        assert!(rig.nudge() > 0);
    }
    assert_eq!(FeedTab::raster_work_here(), (before.0 + 2, before.1 + 1));
    let reads = requests.lock().unwrap();
    assert_eq!(reads.len(), 1);
    assert_eq!(&*reads[0].path, "shots/first image.png");
}

#[test]
fn feed_image_waits_for_the_final_revision_to_be_presented() {
    use ev_desk::feed::view::FeedTab;
    use serde_json::json;
    use std::time::Duration;

    let request = alpha_request("a.png");
    let journal = common::Fixture::parse(
        &common::journal(&[("hi", "unused")])
            .lines()
            .take(4)
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let bus = journal.bus();
    let requests = Requests::default();
    let (_hold_a, a) = oneshot::channel();
    let (_hold_b, b) = oneshot::channel();
    let mut setup = Setup::new(Arc::new(ImageSource {
        journal,
        requests: Arc::clone(&requests),
        held: Mutex::new(vec![("a.png", a), ("b.png", b)]),
        text: String::new(),
        save: Mutex::new(None),
        registration: None,
    }));
    setup.open = vec![request.session];
    let mut rig = Rig::with_setup(setup, Arc::new(ev_live::Firehose::new(common::calm())));
    rig.settle("fixture follow is live", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().status == ev_live::Status::Live)
    });
    bus.append(
        &json!({"seq": 0, "time": "2026-10-18T10:00:05Z", "type": "text",
        "text": {"turn": "t0", "offset": 0, "delta": "![Stream image](a.png)"}})
        .to_string(),
    );
    rig.settle("stream image queued one held read", |_| {
        !requests.lock().unwrap().is_empty()
    });
    assert_eq!(&*requests.lock().unwrap()[0].path, "a.png");
    let (_, row) = common::screen::rows_where(
        &mut rig,
        |body| matches!(body, ev_live::RowBody::Text(block) if &*block.text == "Stream image"),
    )[0];
    assert!(
        common::screen::row(&mut rig, row)
            .unwrap()
            .has("Stream image")
    );

    let feed = rig.desk().feed().unwrap();
    feed.view().set_budget(Duration::ZERO, Duration::ZERO);
    let slot = feed.slot().clone();
    let generation = slot.generation();
    let reads = FeedTab::raster_work_here().1;
    bus.append(
        &json!({"seq": 5, "time": "2026-10-18T10:00:06Z", "type": "message",
        "message": {"role": "assistant", "text": "![Final image](b.png)"}})
        .to_string(),
    );
    common::connection_display::Harness::published(&slot, generation, |snap| snap.seq == 5);
    rig.send(Event::Visibility(true));
    assert!(rig.script.frame(rig.window));
    let feed = rig.desk().feed().unwrap();
    assert_eq!(feed.snapshot().seq, 5, "the frame took the final revision");
    let final_row = feed.row(feed.index_of(row).unwrap()).unwrap();
    assert!(
        matches!(&*final_row.body, ev_live::RowBody::Text(block) if &*block.text == "Final image")
    );
    assert!(
        common::screen::row(&mut rig, row)
            .unwrap()
            .has("Stream image")
    );
    assert_eq!(
        FeedTab::raster_work_here().1,
        reads,
        "B must not queue from A's chunk"
    );

    rig.nudge();
    rig.settle("final image queued a read after being presented", |_| {
        requests.lock().unwrap().len() == 2
    });
    assert!(
        common::screen::row(&mut rig, row)
            .unwrap()
            .has("Final image")
    );
    assert_eq!(&*requests.lock().unwrap()[1].path, "b.png");
}

fn jpeg() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode(&[120; 60 * 30 * 3], 60, 30, image::ExtendedColorType::Rgb8)
        .unwrap();
    bytes
}

#[test]
fn failed_decodes_release_the_document_image_budget() {
    let expected = alpha_request("img/a.png");
    let mut senders = Vec::new();
    let held = [
        "img/a.png",
        "img/b.png",
        "img/c.png",
        "img/d.png",
        "img/e.png",
    ]
    .into_iter()
    .map(|path| {
        let (send, receive) = oneshot::channel();
        senders.push(send);
        (path, receive)
    })
    .collect();
    let mut text = String::new();
    for name in "abcde".chars() {
        writeln!(text, "![{name}](../img/{name}.png)\n").unwrap();
    }
    let (mut rig, _) = image_rig(&expected, text, held);
    open_preview(&mut rig, &expected);

    // Four terminal decode errors would otherwise pin the entire 32 MiB
    // encoded cache, even though none of these loaders can ever reload pixels.
    let invalid: Arc<[u8]> = vec![0; 8 << 20].into();
    let mut senders = senders.into_iter();
    for send in senders.by_ref().take(4) {
        send.send(Arc::clone(&invalid)).unwrap();
    }
    rig.settle("four decode failures show Retry", |desk| {
        desk.shown_preview().is_some_and(|preview| {
            preview
                .view
                .surface()
                .shown_rows()
                .filter(|row| {
                    row.chunk
                        .is_some_and(|chunk| chunk.hit_rect(RETRY).is_some())
                })
                .count()
                == 4
        })
    });
    senders
        .next()
        .unwrap()
        .send(common::png(100, 40).into())
        .unwrap();
    image(&mut rig, (100.0, 40.0), 2);

    let retry = point_of_retry(rig.desk()).expect("decode failure remains retryable");
    rig.click(retry.x, retry.y);
    image(&mut rig, (60.0, 30.0), 4);
}

#[test]
fn a_workspace_image_retries_from_the_presented_row() {
    let expected = alpha_request("img/first image?#.png");
    let beta = DocumentImageRequest {
        session: SessionKey::new("beta", "fixture"),
        ..expected.clone()
    };
    let text = format!(
        "![On screen](../img/first%20image%3F%23.png?v=2#chart)\n\n\
         ![Same asset](%2e%2e/img/first%20image%3F%23.png#overview)\n\n\
         ![Escapes](../%2e%2e/private.png?v=2#chart)\n\n\
         ![Alt](https://example.invalid/image.png)\n\n{}\n\
         ![Far away](../img/offscreen.png)\n",
        "Reading between images.\n\n".repeat(110)
    );
    let (mut rig, requests) = image_rig(&expected, text, Vec::new());
    open_preview(&mut rig, &expected);

    rig.settle("the first read failure offers a presented Retry", |desk| {
        point_of_retry(desk).is_some()
    });
    assert_eq!(&*requests.lock().unwrap(), std::slice::from_ref(&expected));
    let point = point_of_retry(rig.desk()).expect("Retry");
    rig.click(point.x, point.y);

    let alpha_image = image(&mut rig, (60.0, 30.0), 4);
    rig.settle("both aliases paint the same workspace image", |desk| {
        desk.shown_preview().is_some_and(|preview| {
            preview
                .view
                .surface()
                .shown_rows()
                .filter_map(|row| row.chunk)
                .flat_map(ev_draw::chunk::Chunk::images)
                .filter(|image| image.key == alpha_image)
                .count()
                == 2
        })
    });
    assert_eq!(
        *requests.lock().unwrap(),
        [expected.clone(), expected.clone()]
    );

    rig.desk().open_session(&beta.session);
    open_preview(&mut rig, &beta);
    let beta_image = image(&mut rig, (100.0, 40.0), 2);
    assert_ne!(beta_image, alpha_image);
    assert_eq!(
        *requests.lock().unwrap(),
        [expected.clone(), expected, beta]
    );
}

#[test]
fn detached_companion_keeps_its_relative_image_route_across_servers() {
    let alpha = alpha_request("img/scene.png");
    let beta = DocumentImageRequest {
        session: SessionKey::new("beta", "fixture"),
        ..alpha.clone()
    };
    let (send, receive) = oneshot::channel();
    let (mut rig, requests) = image_rig(
        &alpha,
        "![Workspace scene](../img/scene.png)\n".into(),
        vec![("img/scene.png", receive)],
    );
    // Use the companion command, not the inline preview used by open_preview.
    rig.settle("alpha workspace is known", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().facts.cwd == alpha.root)
    });
    rig.desk().open_file_as(&alpha.document, 0, true);
    let alpha_preview = rig.desk().views().shown.unwrap();
    let editor = rig.desk().preview_source(alpha_preview).unwrap();
    rig.settle("alpha relative image requested", |_| {
        requests.lock().unwrap().len() == 1
    });
    rig.desk().close_view(editor);
    rig.nudge();
    assert!(rig.desk().views().get(editor).is_none());
    assert_eq!(rig.desk().preview_source(alpha_preview), None);
    rig.desk().show_view(alpha_preview);
    send.send(common::png(60, 30).into()).unwrap();
    let alpha_image = image(&mut rig, (60.0, 30.0), 4);

    rig.desk().open_session(&beta.session);
    rig.settle("beta workspace is known", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.key() == &beta.session && feed.snapshot().facts.cwd == beta.root
        })
    });
    rig.desk().open_file_as(&beta.document, 0, true);
    let beta_preview = rig.desk().views().shown.unwrap();
    assert_ne!(
        beta_preview, alpha_preview,
        "same path on another server is not a match"
    );
    assert_eq!(rig.desk().preview_source(alpha_preview), None);
    assert_ne!(image(&mut rig, (100.0, 40.0), 2), alpha_image);
    rig.desk().show_view(alpha_preview);
    assert_eq!(image(&mut rig, (60.0, 30.0), 4), alpha_image);
    assert_eq!(*requests.lock().unwrap(), [alpha, beta]);
}

#[test]
fn review_shared_root_reattaches_preview_and_routes_images_to_new_session() {
    let a = alpha_request("img/scene.png");
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    let (send, receive) = oneshot::channel();
    let (mut rig, requests) = image_rig(
        &a,
        "# Shared document\n\n![Workspace scene](../img/scene.png)\n".into(),
        vec![("img/scene.png", receive)],
    );
    rig.settle("A has a native workspace", |desk| {
        desk.feed().is_some_and(|feed| {
            let facts = &feed.snapshot().facts;
            facts.native_file_root && facts.cwd == a.root
        })
    });
    rig.desk().open_file_as(&a.document, 0, true);
    let preview = rig.desk().views().shown.unwrap();
    let editor = rig.desk().preview_source(preview).unwrap();
    rig.settle("A image read held", |_| {
        *requests.lock().unwrap() == [a.clone()]
    });
    rig.desk().close_view(editor);
    rig.nudge();
    assert!(rig.desk().views().get(editor).is_none());
    rig.desk().open_session(&b.session);
    rig.settle("B has the same native workspace", |desk| {
        desk.feed().is_some_and(|feed| {
            let facts = &feed.snapshot().facts;
            feed.key() == &b.session && facts.native_file_root && facts.cwd == b.root
        })
    });
    rig.desk().open_file_as(&b.document, 0, true);
    assert_eq!(rig.desk().views().shown, Some(preview));
    let at = rig.desk().tabs().find(&a.session).unwrap();
    rig.desk().close_tab(at);
    assert!(
        rig.desk().views().get(preview).is_some(),
        "closing A must not close the preview"
    );
    assert_eq!(rig.desk().views().get(preview).unwrap().owner, b.session);
    rig.desk().show_view(preview);
    // If A's read can still deliver, it must not supply B's image.
    let _ = send.send(common::png(20, 10).into());
    image(&mut rig, (60.0, 30.0), 4);
    assert_eq!(*requests.lock().unwrap(), [a, b.clone()]);
    assert!(
        crate::md_preview::painted(&mut rig)
            .iter()
            .any(|s| s.contains("Shared document"))
    );

    let editor = rig.desk().preview_source(preview).unwrap();
    let at = rig.desk().tabs().find(&b.session).unwrap();
    rig.desk().close_tab(at);
    rig.nudge();
    assert!(rig.desk().views().get(editor).is_some());
    assert!(rig.desk().views().get(preview).is_some());
    rig.desk().show_view(preview);
    image(&mut rig, (60.0, 30.0), 4);
    assert_eq!(requests.lock().unwrap().len(), 2);
}

struct SharedSave {
    rig: Rig,
    requests: Requests,
    a: DocumentImageRequest,
    editor: u64,
    preview: u64,
    ack: oneshot::Sender<()>,
    image: oneshot::Sender<Arc<[u8]>>,
}

fn held_shared_save() -> SharedSave {
    hold_shared_save(false, false)
}

fn hold_shared_save(close: bool, restore_editor: bool) -> SharedSave {
    let a = alpha_request("img/scene.png");
    let (send, receive) = oneshot::channel();
    let (ack, saved) = oneshot::channel();
    let text = "A shared document\n\n![Workspace scene](../img/scene.png)\n\n".to_owned()
        + &"More text.\n\n".repeat(100);
    let (mut rig, requests) = image_rig_with_save(
        &a,
        text,
        vec![("img/scene.png", receive)],
        Some((a.session.clone(), saved)),
        restore_editor,
    );
    if restore_editor {
        rig.settle("restored editor is ready", |desk| {
            desk.shown_file_tab_mut()
                .is_some_and(|tab| *tab.host.phase() == ev_desk::document::Phase::Ready)
        });
        rig.preview_shortcut();
    } else {
        confirm_workspace(&mut rig, &a);
        rig.desk().open_file_as(&a.document, 0, true);
    }
    let preview = rig.desk().views().shown.unwrap();
    rig.settle("A image read held", |_| {
        *requests.lock().unwrap() == [a.clone()]
    });
    let editor = rig.desk().preview_source(preview).unwrap();
    if restore_editor {
        // confirm the editor's root after opening its companion
        confirm_workspace(&mut rig, &a);
        rig.desk().open_file_as(&a.document, 0, false);
        assert_eq!(rig.desk().views().shown, Some(editor));
    } else {
        rig.desk().show_file(editor);
    }
    rig.nudge();
    crate::md_preview::type_in_editor(&mut rig, "Draft: ");
    if close {
        rig.nudge();
        assert!(rig.desk().shown_file_tab_mut().unwrap().dirty());
        rig.desk().close_view(editor);
        rig.nudge();
        rig.click_label("Save");
    } else {
        rig.key(Key::char('s'), Modifiers::META, 0);
    }
    assert!(rig.desk().shown_file_tab_mut().unwrap().host.saving());

    SharedSave {
        rig,
        requests,
        a,
        editor,
        preview,
        ack,
        image: send,
    }
}

fn confirm_workspace(rig: &mut Rig, request: &DocumentImageRequest) {
    rig.desk().open_session(&request.session);
    rig.settle("confirmed native workspace", |desk| {
        desk.feed().is_some_and(|feed| {
            let facts = &feed.snapshot().facts;
            feed.key() == &request.session && facts.native_file_root && facts.cwd == request.root
        })
    });
}

fn acknowledge_save(rig: &mut Rig, ack: oneshot::Sender<()>) {
    let before = rig.desk().documents_consumed();
    ack.send(()).unwrap();
    rig.settle("A save acknowledged", |desk| {
        desk.documents_consumed() > before
    });
}

#[test]
fn deferred_preview_link_keeps_the_companion_line_and_image_route() {
    let SharedSave {
        mut rig,
        requests,
        a,
        editor,
        preview,
        ack,
        image: send,
    } = held_shared_save();
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 3, true);
    assert_eq!(rig.desk().views().shown, Some(preview));
    assert_eq!(rig.desk().views().get(preview).unwrap().owner, a.session);
    assert_eq!(
        requests.lock().unwrap().as_slice(),
        std::slice::from_ref(&a)
    );
    // A second request on the same route without a line must not erase it.
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 0, true);
    acknowledge_save(&mut rig, ack);
    assert_eq!(rig.desk().views().shown, Some(preview));
    assert_eq!(rig.desk().preview_source(preview), Some(editor));
    assert_eq!(rig.desk().views().get(preview).unwrap().owner, b.session);
    let _ = send.send(common::png(20, 10).into());
    image(&mut rig, (60.0, 30.0), 4);
    assert_eq!(*requests.lock().unwrap(), [a, b]);
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(2));

    rig.desk().show_file(editor);
    rig.nudge();
    rig.desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor_mut()
        .document_mut()
        .goto_line(5);
    crate::md_preview::type_in_editor(&mut rig, "Live edit: ");
    let revision = rig
        .desk()
        .shown_file_tab_mut()
        .unwrap()
        .host
        .editor()
        .document()
        .buffer()
        .revision();
    rig.desk().show_view(preview);
    rig.settle("same companion paints B's unsaved edit", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && p.shown() == Some(revision))
    });
    assert!(
        crate::md_preview::painted(&mut rig)
            .iter()
            .any(|s| s.contains("Live edit:"))
    );
}

#[test]
fn a_new_editor_route_supersedes_the_queued_preview_link() {
    let SharedSave {
        mut rig,
        requests,
        a,
        editor,
        preview,
        ack,
        image: _image,
    } = held_shared_save();
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    let c = DocumentImageRequest {
        session: SessionKey::new("alpha", "third"),
        ..a.clone()
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 3, true);
    confirm_workspace(&mut rig, &c);
    rig.desk().open_file_as(&c.document, 0, false);
    acknowledge_save(&mut rig, ack);
    assert_eq!(rig.desk().views().shown, Some(editor));
    assert_eq!(
        rig.desk().shown_file_tab_mut().unwrap().session(),
        &c.session
    );
    assert_eq!(rig.desk().preview_source(preview), None);
    assert_eq!(rig.desk().views().get(preview).unwrap().owner, a.session);
    assert_eq!(*requests.lock().unwrap(), [a]);
}

#[test]
fn closing_a_queued_companion_does_not_cancel_the_editor_route_or_reopen_it() {
    let SharedSave {
        mut rig,
        requests,
        a,
        editor,
        preview,
        ack,
        image: _image,
    } = held_shared_save();
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 3, true);
    rig.desk().close_view(preview);
    acknowledge_save(&mut rig, ack);
    assert_eq!(rig.desk().views().shown, Some(editor));
    assert_eq!(
        rig.desk().shown_file_tab_mut().unwrap().session(),
        &b.session
    );
    assert_eq!(rig.desk().views().len(), 1);
    assert_eq!(*requests.lock().unwrap(), [a]);
}

#[test]
fn a_deferred_link_can_create_a_companion_on_admission() {
    let SharedSave {
        mut rig,
        a,
        editor,
        preview,
        ack,
        image: _image,
        ..
    } = held_shared_save();
    rig.desk().close_view(preview);
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 3, true);
    assert_eq!(rig.desk().views().shown, Some(editor));
    acknowledge_save(&mut rig, ack);
    let created = rig.desk().views().shown.unwrap();
    assert_ne!(created, preview);
    assert_eq!(rig.desk().preview_source(created), Some(editor));
    assert_eq!(rig.desk().views().get(created).unwrap().owner, b.session);
    rig.settle("new preview opens at the linked line", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.drawn() && p.top_line() == Some(2))
    });
}

#[test]
fn clean_close_retains_the_confirmed_shared_root_for_preview_reopen() {
    let a = alpha_request("img/scene.png");
    let (send, receive) = oneshot::channel();
    let (mut rig, requests) = image_rig_with_save(
        &a,
        "A shared document\n\n![Workspace scene](../img/scene.png)".into(),
        vec![("img/scene.png", receive)],
        None,
        true,
    );
    rig.settle("restored editor is ready", |desk| {
        desk.shown_file_tab_mut()
            .is_some_and(|tab| *tab.host.phase() == ev_desk::document::Phase::Ready)
    });
    rig.preview_shortcut();
    let preview = rig.desk().views().shown.unwrap();
    let editor = rig.desk().preview_source(preview).unwrap();
    rig.settle("A image read held", |_| {
        *requests.lock().unwrap() == [a.clone()]
    });

    confirm_workspace(&mut rig, &a);
    rig.desk().open_file_as(&a.document, 0, false);
    assert_eq!(rig.desk().views().shown, Some(editor));
    assert!(!rig.desk().shown_file_tab_mut().unwrap().dirty());
    rig.desk().close_view(editor);
    rig.nudge();
    assert!(rig.desk().views().get(editor).is_none());
    assert_eq!(rig.desk().views().len(), 1);
    assert_eq!(rig.desk().preview_source(preview), None);

    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 0, true);
    assert_eq!(
        rig.desk().views().shown,
        Some(preview),
        "B reuses A's preview"
    );
    assert_eq!(rig.desk().views().get(preview).unwrap().owner, b.session);
    assert_eq!(rig.desk().views().len(), 2, "one editor and one preview");
    let _ = send.send(common::png(20, 10).into());
    image(&mut rig, (60.0, 30.0), 4);
    assert_eq!(*requests.lock().unwrap(), [a, b]);
}

#[test]
fn close_save_retains_the_deferred_preview_companion() {
    deferred_preview_after_close_save(true);
}

#[test]
fn close_save_creates_the_deferred_preview_without_a_companion() {
    deferred_preview_after_close_save(false);
}

fn deferred_preview_after_close_save(keep_companion: bool) {
    let SharedSave {
        mut rig,
        requests,
        a,
        editor,
        preview,
        ack,
        image: send,
    } = hold_shared_save(true, keep_companion);
    if !keep_companion {
        rig.desk().close_view(preview);
    }
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 3, true);
    assert_eq!(
        rig.desk().views().shown,
        Some(if keep_companion { preview } else { editor })
    );
    assert_eq!(
        requests.lock().unwrap().as_slice(),
        std::slice::from_ref(&a)
    );
    acknowledge_save(&mut rig, ack);

    assert!(
        rig.desk().views().get(editor).is_none(),
        "A's editor closed"
    );
    let shown = rig.desk().views().shown.expect("deferred preview opens");
    assert_eq!(shown == preview, keep_companion);
    assert_eq!(rig.desk().views().get(shown).unwrap().owner, b.session);
    assert_eq!(rig.desk().views().len(), 1, "no hidden editor");
    assert_eq!(rig.desk().preview_source(shown), None);
    let _ = send.send(common::png(20, 10).into());
    image(&mut rig, (60.0, 30.0), 4);
    assert_eq!(*requests.lock().unwrap(), [a.clone(), b]);
    assert_eq!(rig.desk().shown_preview().unwrap().top_line(), Some(2));

    if keep_companion {
        confirm_workspace(&mut rig, &a);
        rig.desk().open_file_as(&a.document, 0, true);
        assert_eq!(
            rig.desk().views().shown,
            Some(preview),
            "A reuses the companion"
        );
        assert_eq!(rig.desk().views().len(), 2, "one editor and one preview");
    }
}

#[test]
fn close_save_does_not_reopen_an_explicitly_closed_queued_companion() {
    let SharedSave {
        mut rig,
        requests,
        a,
        editor,
        preview,
        ack,
        image: _image,
    } = hold_shared_save(true, false);
    let b = DocumentImageRequest {
        session: SessionKey::new("alpha", "second"),
        ..a.clone()
    };
    confirm_workspace(&mut rig, &b);
    rig.desk().open_file_as(&b.document, 3, true);
    rig.desk().close_view(preview);
    acknowledge_save(&mut rig, ack);
    assert!(rig.desk().views().get(editor).is_none());
    assert_eq!(rig.desk().views().len(), 0);
    assert_eq!(*requests.lock().unwrap(), [a]);
}

#[test]
fn a_workspace_svg_paints_and_zooms_without_another_read() {
    let request = alpha_request("docs/plots/chart.svg");
    let points = "1,2 3,4 ".repeat(1170);
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="20" role="img" aria-label="hourly chart"><rect width="50" height="20" fill="#ff005a"/><polyline points="{points}" fill="none" stroke="#ffffff"/></svg>"##
    );
    let (reply, read) = oneshot::channel();
    reply.send(Arc::from(svg.into_bytes())).unwrap();
    let (mut rig, requests) = image_rig(
        &request,
        "![Chart](plots/chart.svg)\n\n![Web](https://example.invalid/chart.svg)\n".into(),
        vec![("docs/plots/chart.svg", read)],
    );
    open_preview(&mut rig, &request);
    let key = image(&mut rig, (100.0, 40.0), 255);
    let point = {
        let surface = rig.desk().shown_preview().unwrap().view.surface();
        surface
            .shown_rows()
            .find_map(|row| {
                let image = row.chunk?.images().iter().find(|image| image.key == key)?;
                Some(Point::new(
                    row.rect.x + image.rect.x + 5.0,
                    row.rect.y + image.rect.y + 5.0,
                ))
            })
            .expect("presented chart")
    };
    rig.click(point.x, point.y);
    let modal = rig.desk().preview_overview_key().expect("chart zoom opens");
    let images = rig.images.clone();
    rig.settle("the modal paints the chart", |desk| {
        desk.preview_drawn().is_some() && images.resolve(modal).is_some()
    });
    assert_eq!(images.source_size(modal), Some((100, 40)));
    assert_eq!(&*requests.lock().unwrap(), &[request]);
}

#[test]
fn a_ready_workspace_image_opens_the_shared_zoom_viewer_without_another_read() {
    let request = DocumentImageRequest {
        session: SessionKey::new("beta", "fixture"),
        ..alpha_request("img/scene.png")
    };
    let (mut rig, requests) = image_rig(
        &request,
        "![Workspace scene](../img/scene.png)\n\n![External](https://example.invalid/image.png)"
            .into(),
        Vec::new(),
    );
    open_preview(&mut rig, &request);
    let inline = image(&mut rig, (100.0, 40.0), 2);
    let point = {
        let surface = rig.desk().shown_preview().unwrap().view.surface();
        surface
            .shown_rows()
            .find_map(|row| {
                let image = row
                    .chunk?
                    .images()
                    .iter()
                    .find(|image| image.key == inline)?;
                Some(Point::new(
                    row.rect.x + image.rect.x + image.rect.w / 2.0,
                    row.rect.y + image.rect.y + image.rect.h / 2.0,
                ))
            })
            .expect("visible workspace image")
    };
    let at = (point.x, point.y);
    let sidebar = rig.desk().sidebar_open();
    rig.send(Event::Pointer(Pointer::new(PointerKind::Down, at)));
    let key = rig
        .desk()
        .preview_overview_key()
        .expect("shared viewer opened");
    assert_ne!(key, inline);
    // A command queued before the first modal frame must not reach the underlay.
    rig.script.command(Command::Menu(
        ev_desk::keys::Action::ToggleSidebar.menu_id(),
    ));
    assert_eq!(rig.desk().sidebar_open(), sidebar);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Up, at)));
    assert_eq!(&*rig.desk().preview().unwrap().name, "Workspace scene");
    let images = rig.images.clone();
    rig.settle("viewer draws the workspace image", |desk| {
        desk.preview_drawn().is_some() && images.resolve(key).is_some()
    });
    assert_eq!(images.source_size(key), Some((100, 40)));
    let fit = rig.desk().preview_drawn().unwrap().1;
    rig.key(Key::char('='), Modifiers::META, 0);
    assert!(rig.desk().preview_drawn().unwrap().1.w > fit.w);
    rig.key(Key::Escape, Modifiers::NONE, 0);
    assert!(rig.desk().preview().is_none());
    assert!(!images.contains(key), "the modal retires its own overview");
    assert_eq!(drawn(rig.desk(), (100.0, 40.0)), Some(inline));
    assert_eq!(&*requests.lock().unwrap(), &[request]);
}

#[test]
fn a_presented_retry_reads_from_the_replacement_machine_route() {
    use crate::fake_server::{self, FakeServer};
    use ev_desk::staged_feed::ID;
    use ev_live::{ClientConfig, ClientSource};
    use std::time::Duration;

    let alpha = FakeServer::start("alpha");
    let old = FakeServer::start("ssh:beta");
    let replacement = FakeServer::start("ssh:beta");
    let local = DocumentImageRequest {
        session: SessionKey::new("alpha", ID),
        ..alpha_request("img/scene.png")
    };
    let remote = DocumentImageRequest {
        session: SessionKey::new("ssh:beta", ID),
        ..local.clone()
    };
    for (server, title, (width, height)) in [
        (&alpha, "Alpha image", (60, 30)),
        (&old, "Beta image", (80, 50)),
        (&replacement, "Beta image", (100, 40)),
    ] {
        server.set_sessions(&[fake_server::session(
            ID,
            title,
            "idle",
            "2026-10-18T10:00:03Z",
        )]);
        let journal = common::journal_titled(title, &[("hi", "there")]);
        server.set_journal(ID, journal.lines().map(str::to_owned).collect());
        server.set_file(
            ID,
            &local.document,
            "![Route raster](../img/scene.png)\n",
            "v1",
        );
        server.set_image(
            ID,
            &local.path,
            Some(local.root.as_ref()),
            &common::png(width, height),
        );
    }
    let advertise = |server: &FakeServer| {
        alpha.set_machines(vec![
            fake_server::machine("alpha", true, None),
            fake_server::machine("ssh:beta", false, Some(server.path())),
        ]);
    };
    advertise(&old);
    let mut config = ClientConfig::new("ev-desk-image-route-test").socket(alpha.path());
    config.discover_interval = Duration::from_millis(50);
    config.list_interval = Duration::from_millis(40);
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![local.session.clone()];
    let firehose = Arc::new(ev_live::Firehose::new(common::calm()));
    let mut rig = Rig::with_setup(setup, firehose);
    open_preview(&mut rig, &local);
    let local_image = image(&mut rig, (60.0, 30.0), 4);
    let local_tab = rig.desk().views().shown.unwrap();

    let mut held = old.hold_next_image(ID, &remote.path);
    rig.desk().open_session(&remote.session);
    open_preview(&mut rig, &remote);
    let remote_document = Arc::clone(rig.desk().shown_preview().unwrap().document());
    rig.settle("the first remote image response is held", |_| {
        held.entered.try_recv().is_ok()
    });
    advertise(&replacement);
    rig.settle(
        "the connection change offers Retry while the old read is held",
        |desk| point_of_retry(desk).is_some(),
    );
    assert!(
        crate::md_preview::painted(&mut rig)
            .iter()
            .any(|text| text.contains("The machine connection changed"))
    );
    let retry = point_of_retry(rig.desk()).expect("presented Retry");
    rig.click(retry.x, retry.y);

    let remote_image = image(&mut rig, (100.0, 40.0), 2);
    assert_ne!(remote_image, local_image);
    assert!(drawn(rig.desk(), (80.0, 50.0)).is_none());
    assert!(Arc::ptr_eq(
        &remote_document,
        rig.desk().shown_preview().unwrap().document(),
    ));
    let route = format!("/v1/sessions/{ID}/document/image");
    for server in [&alpha, &old, &replacement] {
        assert_eq!(server.seen_where("GET", &route).len(), 1);
    }

    let _ = held.release.send(());
    rig.desk().show_view(local_tab);
    rig.nudge();
    assert_eq!(image(&mut rig, (60.0, 30.0), 4), local_image);
}

#[test]
fn a_revised_and_reopened_preview_retires_held_images() {
    let removed = alpha_request("img/removed.png");
    let staying = alpha_request("img/staying.png");
    let (removed_send, removed_read) = oneshot::channel();
    let (staying_send, staying_read) = oneshot::channel();
    let text = "![Removed](../img/removed.png)\n\n![Staying](../img/staying.png)\n";
    let (mut rig, requests) = image_rig(
        &removed,
        text.into(),
        vec![
            ("img/removed.png", removed_read),
            ("img/staying.png", staying_read),
        ],
    );
    open_preview(&mut rig, &removed);
    rig.settle("both visible images have a held read", |_| {
        requests.lock().unwrap().len() == 2
    });
    {
        let calls = requests.lock().unwrap();
        assert!(calls.contains(&removed));
        assert!(calls.contains(&staying));
    }
    assert!(!removed_send.is_closed());
    assert!(!staying_send.is_closed());

    let tab = rig.desk().shown_preview_editor_mut().expect("file");
    let editor = tab.host.editor_mut().document_mut();
    editor.goto_line(1);
    let delete = KeyEvent::new(KeyState::Down, Key::char('d')).with_text("d");
    let cx = ev_edit::doc::Cx::default();
    editor.key(&delete, &cx);
    editor.key(&delete, &cx);
    assert!(tab.dirty());
    rig.nudge();
    shown(&mut rig);
    rig.settle("the accepted edit drops the removed image read", |_| {
        removed_send.is_closed()
    });
    assert!(
        !staying_send.is_closed(),
        "the unchanged image keeps its read"
    );

    let preview = rig.desk().views().shown.unwrap();
    let source = rig.desk().preview_source(preview).unwrap();
    rig.desk().close_view(preview);
    rig.desk().show_file(source);
    rig.nudge();
    assert!(rig.desk().shown_preview().is_none());
    rig.settle("closing the preview drops its remaining image read", |_| {
        staying_send.is_closed()
    });
    toggle(&mut rig);
    shown(&mut rig);
    let key = image(&mut rig, (60.0, 30.0), 4);
    {
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls.last(), Some(&staying));
    }

    assert!(removed_send.send(common::png(70, 40).into()).is_err());
    assert!(staying_send.send(common::png(80, 50).into()).is_err());
    rig.pump();
    assert_eq!(drawn(rig.desk(), (60.0, 30.0)), Some(key));
}
