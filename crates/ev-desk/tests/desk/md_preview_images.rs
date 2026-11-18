//! Workspace-relative raster images in the native Desk preview.

use crate::common::{self, Rig};
use crate::md_preview::{shown, toggle};

use std::sync::{Arc, Mutex};

use ev_desk::app::{Desk, Setup};
use ev_draw::geom::Point;
use ev_draw::image::ImageKey;
use ev_live::{
    Batch, BoxFuture, DocumentImageRequest, FileContent, FileReadError, RequestError, SessionKey,
    Source,
};
use tokio_util::sync::CancellationToken;

const RETRY: u64 = ev_ui::LINK | (15 << 32);
type Requests = Arc<Mutex<Vec<DocumentImageRequest>>>;

struct ImageSource {
    journal: common::Fixture,
    requests: Requests,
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
        let requests = Arc::clone(&self.requests);
        Box::pin(async move {
            let mut requests = requests.lock().unwrap();
            let result = match request.session.machine.as_ref() {
                "alpha" if requests.is_empty() => Err(RequestError::new("Image is missing")),
                "alpha" => Ok((60, 30)),
                "beta" => Ok((100, 40)),
                _ => Err(RequestError::new("Unknown machine")),
            };
            requests.push(request);
            drop(requests);
            result.map(|(w, h)| common::png(w, h).into())
        })
    }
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
            tab.session == request.session && *tab.host.phase() == ev_desk::document::Phase::Ready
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
fn a_workspace_image_retries_from_the_presented_row() {
    let expected = DocumentImageRequest {
        session: SessionKey::new("alpha", "fixture"),
        root: Arc::from("/w"),
        document: Arc::from("docs/guide.md"),
        path: Arc::from("img/first image.png"),
    };
    let beta = DocumentImageRequest {
        session: SessionKey::new("beta", "fixture"),
        ..expected.clone()
    };
    let requests = Requests::default();
    let text = format!(
        "![On screen](../img/first%20image.png)\n\n\
         ![Same asset](%2e%2e/img/first%20image.png)\n\n\
         ![Escapes](../%2e%2e/private.png)\n\n\
         ![Alt](https://example.invalid/image.png)\n\n{}\n\
         ![Far away](../img/offscreen.png)\n",
        "Reading between images.\n\n".repeat(110)
    );
    let mut setup = Setup::new(Arc::new(ImageSource {
        journal: common::Fixture::parse(&common::journal_titled("Images", &[("hi", "there")])),
        requests: Arc::clone(&requests),
        text,
    }));
    setup.open = vec![expected.session.clone()];
    let firehose = Arc::new(ev_live::Firehose::new(common::calm()));
    let mut rig = Rig::with_setup(setup, firehose);
    open_preview(&mut rig, &expected);

    rig.settle("the first read failure offers a presented Retry", |desk| {
        point_of_retry(desk).is_some()
    });
    assert_eq!(&*requests.lock().unwrap(), std::slice::from_ref(&expected));
    let point = point_of_retry(rig.desk()).expect("Retry");
    rig.click(point.x, point.y);

    let alpha_image = image(&mut rig, (60.0, 30.0), 4);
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
