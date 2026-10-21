//! Images the reader attaches to the next message, and those the
//! transcript shows. A pasted or dropped image is scaled down and
//! uploaded to the session's server off the UI thread, and shows as a
//! slim chip above the box; images of sent messages show as thumbnails
//! decoded once, and either opens in a preview over the window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ev_protocol::Attachment;
use gpui::{
    AnyElement, Context, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, RenderImage, Styled, Window, anchored, deferred, div, img, point,
    prelude::*, px,
};

use super::SessionView;
use crate::cards::{self, clickable};
use crate::icons::{self, Icon};
use crate::images::{self, Prepared, Thumb};
use crate::theme;

/// What the session view keeps of attachments.
pub struct Attaching {
    /// The chips above the box, in the order they came.
    pub pending: Vec<Pending>,
    /// Counts pasted images, which are named `Screenshot N`.
    pasted: usize,
    next_key: u64,
    /// Thumbnails of the images of the session, by ref.
    thumbs: HashMap<String, Loaded>,
    /// Refs to fetch; the newest, last, first.
    wanted: Vec<String>,
    loading: bool,
    pub preview: Option<Preview>,
    /// Counts previews opened.
    opened: u64,
    focus: FocusHandle,
}

impl Attaching {
    pub fn new(cx: &mut Context<SessionView>) -> Self {
        // textures stay in every window's atlas until dropped.
        cx.on_release(|view, cx| view.attaching.free(cx)).detach();
        Self {
            pending: Vec::new(),
            pasted: 0,
            next_key: 0,
            thumbs: HashMap::new(),
            wanted: Vec::new(),
            loading: false,
            preview: None,
            opened: 0,
            focus: cx.focus_handle(),
        }
    }

    /// Frees the textures of every thumbnail and chip from the GPU.
    fn free(&mut self, cx: &mut gpui::App) {
        let thumbs = self.thumbs.drain().filter_map(|(_, loaded)| match loaded {
            Loaded::Ready(thumb) => Some(thumb),
            Loaded::Loading | Loaded::Failed => None,
        });
        for thumb in thumbs {
            cx.drop_image(thumb.image, None);
            cx.drop_image(thumb.icon, None);
        }
        for icon in self.pending.drain(..).filter_map(|p| p.icon) {
            cx.drop_image(icon, None);
        }
    }

    /// The thumbnail of an image, once it is decoded.
    pub fn thumb(&self, reference: &str) -> Option<&Thumb> {
        match self.thumbs.get(reference) {
            Some(Loaded::Ready(thumb)) => Some(thumb),
            _ => None,
        }
    }

    /// Asks for the thumbnails of images not yet fetched.
    pub fn want<'a>(&mut self, attachments: impl IntoIterator<Item = &'a Attachment>) {
        for a in attachments {
            // a fetch that failed, as while the server was away, runs again.
            if matches!(self.thumbs.get(&a.reference), None | Some(Loaded::Failed)) {
                self.thumbs.insert(a.reference.clone(), Loaded::Loading);
                self.wanted.push(a.reference.clone());
            }
        }
    }

    /// Keeps a decoded thumbnail, as a fetch would, for perf cases.
    #[cfg(feature = "perf")]
    pub fn seed(&mut self, reference: &str, thumb: Thumb) {
        self.wanted.retain(|r| r != reference);
        self.thumbs
            .insert(reference.to_string(), Loaded::Ready(thumb));
    }

    /// The attachments of the next message, or why it cannot go yet.
    pub fn ready(&self) -> Result<Vec<Attachment>, String> {
        let mut ready = Vec::new();
        for p in &self.pending {
            match &p.state {
                Upload::Ready(a) => ready.push(a.clone()),
                Upload::Failed(_) => {
                    return Err(format!("{} did not upload. Retry it or remove it.", p.name));
                }
                Upload::Preparing | Upload::Uploading(_) => {
                    return Err(format!("{} is still uploading", p.name));
                }
            }
        }
        Ok(ready)
    }
}

enum Loaded {
    Loading,
    Ready(Thumb),
    Failed,
}

/// An image on its way to the session.
pub struct Pending {
    pub key: u64,
    pub name: String,
    /// The bytes it uploads, or the original's until then.
    pub size: u64,
    pub icon: Option<Arc<RenderImage>>,
    pub state: Upload,
    source: Source,
    prepared: Option<Arc<Prepared>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Upload {
    Preparing,
    /// The percent sent.
    Uploading(u8),
    Ready(Attachment),
    Failed(String),
}

/// Where an image comes from, kept for a retry.
#[derive(Clone)]
enum Source {
    Bytes(Arc<Vec<u8>>),
    Path(PathBuf),
}

/// An image shown over the window.
pub struct Preview {
    /// Tells this preview from one opened later.
    id: u64,
    pub name: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// The image at full size, once decoded; the thumbnail shows until
    /// then.
    pub image: Option<Arc<RenderImage>>,
    pub thumb: Option<Arc<RenderImage>>,
}

impl SessionView {
    /// Takes the images pasted into the box.
    pub(super) fn attach_pasted(&mut self, cx: &mut Context<Self>) {
        let images = self.editor.update(cx, |editor, _| editor.take_pasted());
        for image in images {
            self.attaching.pasted += 1;
            let name = format!("Screenshot {}", self.attaching.pasted);
            self.attach(name, Source::Bytes(Arc::new(image.bytes)), cx);
        }
    }

    /// Takes the image files dropped on the session.
    pub fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let mut skipped = 0;
        for path in paths {
            if !images::is_image_path(path) {
                skipped += 1;
                continue;
            }
            let name = path
                .file_name()
                .map_or_else(|| "image".to_string(), |n| n.to_string_lossy().into_owned());
            self.attach(name, Source::Path(path.clone()), cx);
        }
        if skipped > 0 {
            self.notice = Some("Only images can be attached".into());
        }
        cx.notify();
    }

    fn attach(&mut self, name: String, source: Source, cx: &mut Context<Self>) {
        let key = self.attaching.next_key;
        self.attaching.next_key += 1;
        let size = match &source {
            Source::Bytes(bytes) => bytes.len() as u64,
            Source::Path(path) => std::fs::metadata(path).map_or(0, |m| m.len()),
        };
        self.attaching.pending.push(Pending {
            key,
            name,
            size,
            icon: None,
            state: Upload::Preparing,
            source: source.clone(),
            prepared: None,
        });
        self.notice = None;
        Self::prepare(key, source, cx);
        cx.notify();
    }

    /// Scales and encodes an image off the UI thread, then uploads it.
    fn prepare(key: u64, source: Source, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let raw = match source {
                        Source::Bytes(bytes) => bytes,
                        Source::Path(path) => Arc::new(
                            std::fs::read(&path)
                                .map_err(|err| format!("Could not read it: {err}"))?,
                        ),
                    };
                    images::prepare(&raw)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                let Some(p) = view.pending_mut(key) else {
                    return;
                };
                match prepared {
                    Ok(prepared) => {
                        let prepared = Arc::new(prepared);
                        p.icon = Some(prepared.thumb.icon.clone());
                        p.size = prepared.bytes.len() as u64;
                        p.prepared = Some(prepared.clone());
                        view.upload(key, prepared, cx);
                    }
                    Err(err) => {
                        p.state = Upload::Failed(err.clone());
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Uploads a prepared image to the session's server, with its
    /// progress on the chip.
    fn upload(&mut self, key: u64, prepared: Arc<Prepared>, cx: &mut Context<Self>) {
        if let Some(p) = self.pending_mut(key) {
            p.state = Upload::Uploading(0);
        }
        let client = self.client.clone();
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = async_channel::unbounded::<u8>();
            let bytes = prepared.clone();
            let sent = cx.background_executor().spawn(async move {
                let total = bytes.bytes.len().max(1);
                let mut last = 0;
                let result = client.upload(&session, bytes.mime, &bytes.bytes, &mut |n| {
                    // a few updates, not one per chunk.
                    let percent = u8::try_from(n * 100 / total).unwrap_or(100);
                    if percent >= last + 5 {
                        last = percent;
                        let _ = tx.try_send(percent);
                    }
                });
                drop(tx);
                result
            });
            while let Ok(percent) = rx.recv().await {
                let progressed = this.update(cx, |view, cx| {
                    if let Some(p) = view.pending_mut(key)
                        && matches!(p.state, Upload::Uploading(_))
                    {
                        p.state = Upload::Uploading(percent);
                        cx.notify();
                    }
                });
                if progressed.is_err() {
                    return;
                }
            }
            let result = sent.await;
            let _ = this.update(cx, |view, cx| view.uploaded(key, &prepared, result, cx));
        })
        .detach();
    }

    fn uploaded(
        &mut self,
        key: u64,
        prepared: &Prepared,
        result: Result<Attachment, ev_client::Error>,
        cx: &mut Context<Self>,
    ) {
        // fields apart, so the chip and the thumbnails borrow at once.
        let Some(p) = self.attaching.pending.iter_mut().find(|p| p.key == key) else {
            return;
        };
        match result {
            Ok(mut attachment) => {
                attachment.name.clone_from(&p.name);
                // the message shows at once, without a download.
                self.attaching.thumbs.insert(
                    attachment.reference.clone(),
                    Loaded::Ready(prepared.thumb.clone()),
                );
                p.state = Upload::Ready(attachment);
            }
            Err(err) => {
                let why = match err.code() {
                    None if matches!(err, ev_client::Error::Refused { status: 404, .. }) => {
                        "this server takes no images; update ev there".to_string()
                    }
                    _ => err.to_string(),
                };
                self.notice = Some(format!("Could not upload {}: {why}", p.name));
                p.state = Upload::Failed(why);
            }
        }
        cx.notify();
    }

    fn pending_mut(&mut self, key: u64) -> Option<&mut Pending> {
        self.attaching.pending.iter_mut().find(|p| p.key == key)
    }

    pub fn retry_attachment(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(p) = self.pending_mut(key) else {
            return;
        };
        if let Some(prepared) = p.prepared.clone() {
            self.upload(key, prepared, cx);
        } else {
            p.state = Upload::Preparing;
            let source = p.source.clone();
            Self::prepare(key, source, cx);
        }
        self.notice = None;
        cx.notify();
    }

    pub fn remove_attachment(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(at) = self.attaching.pending.iter().position(|p| p.key == key) else {
            return;
        };
        let removed = self.attaching.pending.remove(at);
        // an uploaded image's icon stays for the transcript; others go.
        if let (Some(icon), false) = (removed.icon, matches!(removed.state, Upload::Ready(_))) {
            cx.drop_image(icon, None);
        }
        self.notice = None;
        cx.notify();
    }

    /// Puts the attachments of a message that failed to send back above
    /// the box.
    pub(super) fn restore_attachments(&mut self, attachments: &[Attachment]) {
        for a in attachments {
            let key = self.attaching.next_key;
            self.attaching.next_key += 1;
            let icon = self.attaching.thumb(&a.reference).map(|t| t.icon.clone());
            self.attaching.pending.push(Pending {
                key,
                name: a.name.clone(),
                size: a.size,
                icon,
                state: Upload::Ready(a.clone()),
                source: Source::Bytes(Arc::default()),
                prepared: None,
            });
        }
    }

    /// Fetches and decodes the wanted thumbnails, one at a time, newest
    /// first, off the UI thread.
    pub(super) fn load_thumbs(&mut self, cx: &mut Context<Self>) {
        if self.attaching.loading || self.attaching.wanted.is_empty() {
            return;
        }
        self.attaching.loading = true;
        let client = self.client.clone();
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(reference)) = this.update(cx, |view, _| view.attaching.wanted.pop())
                else {
                    let _ = this.update(cx, |view, _| view.attaching.loading = false);
                    return;
                };
                let (client, session, wanted) =
                    (client.clone(), session.clone(), reference.clone());
                let thumb = cx
                    .background_executor()
                    .spawn(async move {
                        let bytes = client.blob(&session, &wanted).map_err(|e| e.to_string())?;
                        images::decode_thumb(&bytes)
                    })
                    .await;
                let applied = this.update(cx, |view, cx| {
                    let loaded = thumb.map_or(Loaded::Failed, Loaded::Ready);
                    view.attaching.thumbs.insert(reference, loaded);
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Opens an image of the transcript in the preview; its full size
    /// comes from the server.
    pub fn preview_attachment(
        &mut self,
        a: &Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let thumb = self.attaching.thumb(&a.reference).map(|t| t.image.clone());
        let id = self.open_preview(
            Preview {
                name: a.name.clone(),
                size: a.size,
                width: a.width,
                height: a.height,
                image: None,
                thumb,
                id: 0,
            },
            window,
        );
        let client = self.client.clone();
        let session = self.id.clone();
        let reference = a.reference.clone();
        Self::decode_preview(id, cx, move || {
            client.blob(&session, &reference).map_err(|e| e.to_string())
        });
        cx.notify();
    }

    /// Opens a chip's image in the preview.
    pub fn preview_pending(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.attaching.pending.iter().find(|p| p.key == key) else {
            return;
        };
        let (name, size) = (p.name.clone(), p.size);
        match (&p.state, p.prepared.clone()) {
            (_, Some(prepared)) => {
                let id = self.open_preview(
                    Preview {
                        name,
                        size,
                        width: prepared.thumb.width,
                        height: prepared.thumb.height,
                        image: None,
                        thumb: Some(prepared.thumb.image.clone()),
                        id: 0,
                    },
                    window,
                );
                Self::decode_preview(id, cx, move || Ok(prepared.bytes.clone()));
            }
            (Upload::Ready(a), None) => {
                let a = a.clone();
                self.preview_attachment(&a, window, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// Shows a preview and answers its id, which its decode checks.
    fn open_preview(&mut self, mut preview: Preview, window: &mut Window) -> u64 {
        self.attaching.opened += 1;
        preview.id = self.attaching.opened;
        self.attaching.preview = Some(preview);
        self.attaching.focus.focus(window);
        self.attaching.opened
    }

    /// Decodes the full image of preview `id`, unless another preview
    /// opened meanwhile.
    fn decode_preview(
        id: u64,
        cx: &mut Context<Self>,
        bytes: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { images::decode_full(&bytes()?) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match (view.attaching.preview.as_mut(), image) {
                    (Some(preview), Ok(image)) if preview.id == id => {
                        preview.image = Some(image);
                        cx.notify();
                    }
                    // a later preview, or none, shows now.
                    _ => {}
                }
            });
        })
        .detach();
    }

    pub fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(preview) = self.attaching.preview.take()
            && let Some(image) = preview.image
        {
            // a full-size image leaves the window's texture atlas.
            let _ = window.drop_image(image);
        }
        self.focus_box(window, cx);
        cx.notify();
    }

    /// A user message with the thumbnails of its images.
    pub(super) fn user_card(
        &self,
        ix: usize,
        key: super::Key,
        text: &str,
        attachments: &[Attachment],
        view: &Entity<Self>,
    ) -> AnyElement {
        let shots: Vec<cards::Shot> = attachments
            .iter()
            .map(|a| {
                (
                    a,
                    self.attaching.thumb(&a.reference).map(|t| t.image.clone()),
                )
            })
            .collect();
        let full = self.folds.full.contains(&key);
        cards::user(
            ix,
            key,
            text,
            &shots,
            self.fork_button(ix, key, view),
            full,
            view,
        )
    }

    /// The chips above the box, in a row that scrolls and fades at its
    /// right edge.
    pub(super) fn attachment_row(&self, view: &Entity<Self>) -> Option<AnyElement> {
        if self.attaching.pending.is_empty() {
            return None;
        }
        let ground: gpui::Hsla = theme::ground().into();
        let fade = gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(ground.opacity(0.), 0.),
            gpui::linear_color_stop(ground, 1.),
        );
        let row = div()
            .id("attachments")
            .flex()
            .items_center()
            .gap_1p5()
            .pr(px(32.))
            .overflow_x_scroll()
            .children(self.attaching.pending.iter().map(|p| chip(p, view)));
        Some(
            div()
                .relative()
                .mb_1p5()
                .child(row)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(px(32.))
                        .bg(fade),
                )
                .into_any_element(),
        )
    }

    /// The image over the window, when one is open.
    pub(super) fn preview_overlay(
        &self,
        window: &Window,
        view: &Entity<Self>,
    ) -> Option<AnyElement> {
        let preview = self.attaching.preview.as_ref()?;
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let (w, h) = fit(preview.width, preview.height, vw - 96., vh - 120.);
        let image = preview.image.as_ref().or(preview.thumb.as_ref());
        let close = view.clone();
        let keys = view.clone();
        let picture = div()
            .id("preview-image")
            .w(px(w))
            .h(px(h))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(theme::panel())
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(image.map(|image| img(image.clone()).w(px(w)).h(px(h)).rounded(px(10.))));
        let caption = div()
            .mt_3()
            .flex()
            .items_center()
            .text_xs()
            .text_color(gpui::white().opacity(0.85))
            .child(div().child(preview.name.clone()))
            .child(div().ml_2().opacity(0.7).child(format!(
                "{} \u{b7} {}\u{d7}{}",
                theme::bytes(preview.size),
                preview.width,
                preview.height
            )));
        let scrim = div()
            .id("preview")
            .track_focus(&self.attaching.focus)
            .w(px(vw))
            .h(px(vh))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.72))
            .on_key_down(move |e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" || e.keystroke.key == "space" {
                    keys.update(cx, |v, cx| v.close_preview(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                close.update(cx, |v, cx| v.close_preview(window, cx));
            })
            .child(picture)
            .child(caption);
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(scrim))
                .with_priority(10)
                .into_any_element(),
        )
    }
}

/// Fits an image in a box without growing it past its own pixels at
/// two to a point.
#[allow(clippy::cast_precision_loss)] // image sides are far below 2^24
fn fit(width: u32, height: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    let (w, h) = (width.max(1) as f32 / 2., height.max(1) as f32 / 2.);
    let scale = (max_w / w).min(max_h / h).clamp(0.05, 1.);
    (w * scale, h * scale)
}

/// One chip: a slim pill with the image, its name, and its size, or
/// what keeps it from going.
fn chip(p: &Pending, view: &Entity<SessionView>) -> AnyElement {
    let key = p.key;
    let group: gpui::SharedString = format!("attachment-{key}").into();
    let failed = matches!(p.state, Upload::Failed(_));
    let detail = match &p.state {
        Upload::Preparing => "Preparing".to_string(),
        Upload::Uploading(percent) => format!("{percent}%"),
        Upload::Ready(_) => theme::bytes(p.size),
        Upload::Failed(_) => "Failed".to_string(),
    };
    let dim = matches!(p.state, Upload::Preparing | Upload::Uploading(_));
    let thumb = div()
        .size(px(images::ICON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .overflow_hidden()
        .bg(if failed {
            tint(theme::danger(), 0.12)
        } else {
            theme::hover().into()
        });
    let thumb = match (&p.icon, failed) {
        (_, true) => thumb.child(icons::icon(Icon::CircleAlert, 12., theme::danger())),
        (Some(icon), false) => thumb.child(
            img(icon.clone())
                .size(px(images::ICON))
                .rounded(px(5.))
                .when(dim, |i| i.opacity(0.45)),
        ),
        (None, false) => thumb.child(icons::icon(Icon::Image, 12., theme::faint())),
    };
    let open = view.clone();
    let remove = view.clone();
    let mut pill = clickable(ElementId::NamedInteger("attachment".into(), key))
        .group(group.clone())
        .flex_none()
        .h(px(28.))
        .pl(px(4.))
        .pr(px(6.))
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(if failed {
            tint(theme::danger(), 0.45)
        } else {
            theme::border().into()
        })
        .bg(theme::raised())
        .hover(|c| c.bg(theme::hover()))
        .on_click(move |_, window, cx| open.update(cx, |v, cx| v.preview_pending(key, window, cx)))
        .child(thumb)
        .child(
            div()
                .ml_2()
                .max_w(px(180.))
                .truncate()
                .text_size(px(12.5))
                .text_color(theme::text())
                .child(p.name.clone()),
        )
        .child(
            div()
                .ml_1p5()
                .flex_none()
                .text_size(px(11.5))
                .text_color(if failed {
                    theme::danger()
                } else if dim {
                    theme::accent()
                } else {
                    theme::faint()
                })
                .child(detail),
        );
    if failed {
        let retry = view.clone();
        pill = pill.child(
            chip_button(
                ElementId::NamedInteger("attachment-retry".into(), key),
                Icon::RotateCw,
            )
            .on_click(move |_, _, cx| retry.update(cx, |v, cx| v.retry_attachment(key, cx))),
        );
    }
    pill.child(
        chip_button(
            ElementId::NamedInteger("attachment-remove".into(), key),
            Icon::X,
        )
        .when(!failed, |b| {
            b.opacity(0.5).group_hover(group, |b| b.opacity(1.))
        })
        .on_click(move |_, _, cx| remove.update(cx, |v, cx| v.remove_attachment(key, cx))),
    )
    .into_any_element()
}

fn tint(color: gpui::Rgba, alpha: f32) -> gpui::Hsla {
    gpui::Hsla::from(color).opacity(alpha)
}

fn chip_button(id: ElementId, icon: Icon) -> gpui::Stateful<gpui::Div> {
    clickable(id)
        .ml_1()
        .size(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .hover(|b| b.bg(theme::selected()))
        .child(icons::icon(icon, 11., theme::muted()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_fit_the_window_at_two_pixels_a_point() {
        assert_eq!(fit(800, 600, 1000., 1000.), (400., 300.));
        assert_eq!(fit(4000, 2000, 1000., 1000.), (1000., 500.));
        assert_eq!(fit(2000, 4000, 1000., 500.), (250., 500.));
    }
}
