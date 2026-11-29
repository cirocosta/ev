//! Workspace-relative raster images in the native Desk preview.

use crate::common::{self, Rig};
use crate::md_preview::{shown, toggle};

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use ev_desk::app::{Desk, Setup};
use ev_draw::geom::Point;
use ev_draw::image::ImageKey;
use ev_host::{Command, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind};
use ev_live::{
    Batch, BoxFuture, DocumentImageRequest, FileContent, FileReadError, RequestError, SessionKey,
    Source,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const RETRY: u64 = ev_ui::LINK | (19 << 32);
type Requests = Arc<Mutex<Vec<DocumentImageRequest>>>;
type Held = (&'static str, oneshot::Receiver<Arc<[u8]>>);

struct ImageSource {
    journal: common::Fixture,
    requests: Requests,
    held: Mutex<Vec<Held>>,
    text: String,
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
        let requests = Arc::clone(&self.requests);
        Box::pin(async move {
            let result = {
                let mut requests = requests.lock().unwrap();
                let result = match request.session.machine.as_ref() {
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
    let requests = Requests::default();
    let mut setup = Setup::new(Arc::new(ImageSource {
        journal: common::Fixture::parse(&common::journal_titled("Images", &[("hi", "there")])),
        requests: Arc::clone(&requests),
        held: Mutex::new(held),
        text,
    }));
    setup.open = vec![request.session.clone()];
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
    let local_tab = rig.desk().file_tabs().shown_tab().unwrap().serial;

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
    rig.desk().show_file(local_tab);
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

    let tab = rig.desk().shown_file_tab_mut().expect("file");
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

    rig.click_label("Edit");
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
