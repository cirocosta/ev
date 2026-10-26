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
use super::annotating::Markup;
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
    wanted: Vec<(String, Option<(ev_client::Client, String)>)>,
    loading: bool,
    pub preview: Option<Preview>,
    pub(super) markup: Option<Markup>,
    pub(super) saving_markup: Option<u64>,
    pub(super) next_markup: u64,
    pub(super) refocus_preview: bool,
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
            markup: None,
            saving_markup: None,
            next_markup: 0,
            refocus_preview: false,
            opened: 0,
            focus: cx.focus_handle(),
        }
    }

    pub(super) fn capture(&self) -> (Vec<Attachment>, Vec<String>) {
        let mut ready = Vec::new();
        let mut interrupted = Vec::new();
        for pending in &self.pending {
            match &pending.state {
                Upload::Ready(a) => ready.push(a.clone()),
                _ => interrupted.push(pending.name.clone()),
            }
        }
        (ready, interrupted)
    }

    pub(super) fn restore(&mut self, attachments: &[Attachment]) {
        for attachment in attachments {
            let key = self.next_key;
            self.next_key += 1;
            self.pending.push(Pending {
                key,
                name: attachment.name.clone(),
                size: 0,
                icon: None,
                state: Upload::Ready(attachment.clone()),
                source: Source::Bytes(Arc::new(Vec::new())),
                prepared: None,
            });
        }
    }

    pub(super) fn restore_interrupted(&mut self, names: &[String]) {
        for name in names {
            let key = self.next_key;
            self.next_key += 1;
            self.pending.push(Pending {
                key,
                name: name.clone(),
                size: 0,
                icon: None,
                state: Upload::Failed(
                    "Upload interrupted. Remove this selection and select the file again.".into(),
                ),
                source: Source::Interrupted,
                prepared: None,
            });
        }
    }

    /// Frees the textures of every thumbnail and chip from the GPU.
    fn free(&mut self, cx: &mut gpui::App) {
        self.free_preview(cx);
        let thumbs = self.thumbs.drain().filter_map(|(_, loaded)| match loaded {
            Loaded::Ready(thumb) => Some(thumb),
            Loaded::Loading | Loaded::Failed => None,
        });
        for thumb in thumbs {
            cx.drop_image(thumb.image, None);
            cx.drop_image(thumb.icon, None);
        }
        for pending in self.pending.drain(..) {
            if matches!(pending.state, Upload::Local)
                && let Some(prepared) = pending.prepared
            {
                cx.drop_image(prepared.thumb.image.clone(), None);
            }
            if let Some(icon) = pending.icon {
                cx.drop_image(icon, None);
            }
        }
    }

    pub(super) fn free_preview(&mut self, cx: &mut gpui::App) {
        self.markup = None;
        if let Some(preview) = self.preview.take()
            && let Some(image) = preview.image
        {
            cx.drop_image(image, None);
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
                self.wanted.push((a.reference.clone(), None));
            }
        }
    }

    /// Keeps a decoded thumbnail, as a fetch would, for perf cases.
    #[cfg(feature = "perf")]
    pub fn seed(&mut self, reference: &str, thumb: Thumb) {
        self.wanted.retain(|(r, _)| r != reference);
        self.thumbs
            .insert(reference.to_string(), Loaded::Ready(thumb));
    }

    /// The attachments of the next message, or why it cannot go yet.
    pub fn ready(&self) -> Result<Vec<Attachment>, String> {
        if self.markup.is_some() {
            return Err("Finish or cancel the image annotation before sending".into());
        }
        let mut ready = Vec::new();
        for p in &self.pending {
            match &p.state {
                Upload::Ready(a) => ready.push(a.clone()),
                Upload::Failed(_) => {
                    return Err(format!("{} did not upload. Retry it or remove it.", p.name));
                }
                Upload::Local | Upload::Preparing | Upload::Uploading(_) => {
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
    /// prepared locally; a real session must exist before upload.
    Local,
    /// The percent sent.
    Uploading(u8),
    Ready(Attachment),
    Failed(String),
}

/// Where an image comes from, kept for a retry.
#[derive(Clone)]
enum Source {
    Interrupted,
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
    pub(super) source: Option<Arc<crate::annotation::geometry::Source>>,
    pub(super) target: Option<u64>,
    pub(super) error: Option<String>,
}

impl SessionView {
    pub(super) fn markup_target_ready(&self, target: Option<u64>) -> bool {
        if self.initial.is_some() {
            return false;
        }
        target.is_none_or(|key| {
            self.attaching
                .pending
                .iter()
                .any(|p| p.key == key && matches!(p.state, Upload::Ready(_)))
        })
    }

    pub(super) fn commit_markup(
        &mut self,
        target: Option<u64>,
        prepared: &Arc<Prepared>,
        bytes: Arc<Vec<u8>>,
        attachment: Attachment,
    ) -> bool {
        if !self.markup_target_ready(target) {
            return false;
        }
        let key = target.unwrap_or_else(|| {
            let key = self.attaching.next_key;
            self.attaching.next_key += 1;
            self.attaching.pending.push(Pending {
                key,
                name: attachment.name.clone(),
                size: attachment.size,
                icon: None,
                state: Upload::Ready(attachment.clone()),
                source: Source::Bytes(bytes.clone()),
                prepared: None,
            });
            key
        });
        let pending = self.pending_mut(key).unwrap();
        pending.size = prepared.bytes.len() as u64;
        pending.icon = Some(prepared.thumb.icon.clone());
        pending.source = Source::Bytes(bytes);
        pending.prepared = Some(prepared.clone());
        pending.state = Upload::Ready(attachment.clone());
        self.attaching
            .thumbs
            .insert(attachment.reference, Loaded::Ready(prepared.thumb.clone()));
        true
    }

    pub(crate) fn initial_images(&self) -> Result<Vec<super::initial::Image>, String> {
        if self.draft.is_some() || self.attaching.markup.is_some() {
            return Err("Finish editing the draft before sending".into());
        }
        self.attaching
            .pending
            .iter()
            .map(|pending| match (&pending.state, &pending.prepared) {
                (Upload::Local, Some(prepared)) => Ok(super::initial::Image {
                    key: pending.key,
                    name: pending.name.clone(),
                    prepared: prepared.clone(),
                }),
                (Upload::Failed(why), _) => {
                    Err(format!("{}: {why}. Retry or remove it.", pending.name))
                }
                _ => Err(format!("{} is still being prepared", pending.name)),
            })
            .collect()
    }

    pub(super) fn bind_initial_images(
        &mut self,
        frozen: &std::collections::HashSet<u64>,
        images: &[super::initial::Image],
        uploaded: &[Attachment],
        cx: &mut Context<Self>,
    ) {
        for (image, attachment) in images.iter().zip(uploaded) {
            self.attaching.thumbs.insert(
                attachment.reference.clone(),
                Loaded::Ready(image.prepared.thumb.clone()),
            );
        }
        for pending in self
            .attaching
            .pending
            .extract_if(.., |pending| frozen.contains(&pending.key))
        {
            let cached = images
                .iter()
                .take(uploaded.len())
                .any(|image| image.key == pending.key);
            if !cached {
                if let Some(prepared) = pending.prepared {
                    cx.drop_image(prepared.thumb.image.clone(), None);
                }
                if let Some(icon) = pending.icon {
                    cx.drop_image(icon, None);
                }
            }
        }
        let ready: Vec<_> = self
            .attaching
            .pending
            .iter()
            .filter(|pending| matches!(pending.state, Upload::Local))
            .filter_map(|pending| {
                pending
                    .prepared
                    .clone()
                    .map(|prepared| (pending.key, prepared))
            })
            .collect();
        for (key, prepared) in ready {
            self.upload(key, prepared, cx);
        }
    }

    /// Takes the images pasted into the box.
    pub(super) fn attach_pasted(&mut self, cx: &mut Context<Self>) {
        if self.composer_hidden() {
            return;
        }
        let images = self.editor.update(cx, |editor, _| editor.take_pasted());
        for image in images {
            self.attaching.pasted += 1;
            let name = format!("Screenshot {}", self.attaching.pasted);
            self.attach(name, Source::Bytes(Arc::new(image.bytes)), cx);
        }
    }

    /// Takes the image files dropped on the session.
    pub fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.composer_hidden() {
            return;
        }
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
            Source::Interrupted => 0,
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
                        Source::Interrupted => {
                            return Err("Upload interrupted. Select the file again.".into());
                        }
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
        if self.initial.is_some() {
            if let Some(p) = self.pending_mut(key) {
                p.state = Upload::Local;
            }
            cx.notify();
            return;
        }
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
        if self
            .initial
            .as_ref()
            .is_some_and(|initial| initial.frozen.contains(&key))
        {
            return;
        }
        let Some(p) = self.pending_mut(key) else {
            return;
        };
        if matches!(p.source, Source::Interrupted) {
            self.notice = Some("This upload was interrupted. Remove the selection and select the original file again.".into());
            cx.notify();
            return;
        }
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
        if self
            .initial
            .as_ref()
            .is_some_and(|initial| initial.frozen.contains(&key))
        {
            return;
        }
        let Some(at) = self.attaching.pending.iter().position(|p| p.key == key) else {
            return;
        };
        let removed = self.attaching.pending.remove(at);
        if matches!(removed.state, Upload::Local)
            && let Some(prepared) = &removed.prepared
        {
            cx.drop_image(prepared.thumb.image.clone(), None);
        }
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

    /// Collapsed tool results retain metadata without fetching images.
    pub(super) fn want_tool_thumbs(&mut self) {
        for key in &self.folds.calls {
            let transcript = match key.call {
                Some(call) => {
                    let Some(child) = self.children.get(&call) else {
                        continue;
                    };
                    &child.transcript
                }
                None => &self.transcript,
            };
            let Some(ev_protocol::Entry::Turn(turn)) = transcript.entries.get(key.entry) else {
                continue;
            };
            let Some(ev_protocol::Item::Tool(tool)) = turn.items.get(key.item) else {
                continue;
            };
            if let Some(attachments) = tool.result.as_ref().and_then(|r| r.attachments.as_deref()) {
                let origin = if key.call.is_some() {
                    let Some(origin) = self.attachment_origin(key.call) else {
                        continue;
                    };
                    Some(origin)
                } else {
                    None
                };
                let start = self.attaching.wanted.len();
                self.attaching.want(attachments);
                for (_, source) in &mut self.attaching.wanted[start..] {
                    source.clone_from(&origin);
                }
            }
        }
    }

    /// Fetches and decodes wanted thumbnails off the UI thread.
    pub(super) fn load_thumbs(&mut self, cx: &mut Context<Self>) {
        if self.attaching.loading || self.attaching.wanted.is_empty() {
            return;
        }
        self.attaching.loading = true;
        let client = self.client.clone();
        let session = self.id.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some((reference, origin))) =
                    this.update(cx, |view, _| view.attaching.wanted.pop())
                else {
                    let _ = this.update(cx, |view, _| view.attaching.loading = false);
                    return;
                };
                let (client, session) = origin.unwrap_or_else(|| (client.clone(), session.clone()));
                let wanted = reference.clone();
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

    /// Resolves the session that owns a transcript image, not the displaying parent.
    fn attachment_origin(
        &self,
        call: Option<(usize, usize)>,
    ) -> Option<(ev_client::Client, String)> {
        let Some(call) = call else {
            return Some((self.client.clone(), self.id.clone()));
        };
        let child = self.children.get(&call)?;
        let client = if child.machine == self.machine {
            self.client.clone()
        } else {
            self.clients.borrow().get(&child.machine)?.clone()
        };
        Some((client, child.session.clone()))
    }

    pub fn preview_transcript_attachment(
        &mut self,
        a: &Attachment,
        key: super::Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((client, session)) = self.attachment_origin(key.call) else {
            return;
        };
        self.preview_from(a, client, session, window, cx);
    }

    /// Opens an image of the transcript in the preview; its full size
    /// comes from the server.
    pub fn preview_attachment(
        &mut self,
        a: &Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preview_from(a, self.client.clone(), self.id.clone(), window, cx);
    }

    fn preview_from(
        &mut self,
        a: &Attachment,
        client: ev_client::Client,
        session: String,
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
                source: None,
                target: None,
                error: None,
            },
            window,
        );
        let reference = a.reference.clone();
        Self::decode_preview(id, cx, move || {
            client.blob(&session, &reference).map_err(|e| e.to_string())
        });
        cx.notify();
    }

    /// opens offline fixture bytes through the normal preview and annotation paths.
    pub(crate) fn preview_study(
        &mut self,
        bytes: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.open_preview(
            Preview {
                name: "Synthetic layout example.png".into(),
                size: bytes.len() as u64,
                width: 1440,
                height: 800,
                image: None,
                thumb: None,
                id: 0,
                source: None,
                target: None,
                error: None,
            },
            window,
        );
        Self::decode_preview(id, cx, move || Ok(bytes));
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
                        source: None,
                        target: Some(key),
                        error: None,
                    },
                    window,
                );
                Self::decode_preview(id, cx, move || Ok(prepared.bytes.clone()));
            }
            (Upload::Ready(a), None) => {
                let a = a.clone();
                self.preview_attachment(&a, window, cx);
                if let Some(preview) = self.attaching.preview.as_mut() {
                    preview.target = Some(key);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Shows a preview and answers its id, which its decode checks.
    fn open_preview(&mut self, mut preview: Preview, window: &mut Window) -> u64 {
        self.attaching.markup = None;
        if let Some(old) = self.attaching.preview.take()
            && let Some(image) = old.image
        {
            let _ = window.drop_image(image);
        }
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
                .spawn(async move {
                    let source = crate::annotation::geometry::Source::decode(&bytes()?)?;
                    let image = images::texture(source.pixels.clone());
                    Ok::<_, String>((Arc::new(source), image))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                match (view.attaching.preview.as_mut(), image) {
                    (Some(preview), Ok((source, image))) if preview.id == id => {
                        preview.width = source.pixels.width();
                        preview.height = source.pixels.height();
                        preview.source = Some(source);
                        preview.image = Some(image);
                        cx.notify();
                    }
                    (Some(preview), Err(error)) if preview.id == id => {
                        preview.error = Some(error);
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
        self.attaching.free_preview(cx);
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
            (ix, key),
            text,
            &shots,
            self.fork_button(ix, key, view),
            full,
            view,
            self.search_decoration(key, super::search::Kind::User),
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
            .debug_selector(|| "composer-attachments".into())
            .children(self.attaching.pending.iter().map(|p| {
                chip(
                    p,
                    view,
                    self.initial
                        .as_ref()
                        .is_some_and(|initial| initial.frozen.contains(&p.key)),
                )
            }));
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

    fn annotation_tools(&self, preview: &Preview, view: &Entity<Self>) -> Option<AnyElement> {
        use crate::annotation::geometry::{Color, Tool};
        if preview.source.is_none()
            || self.submitting.is_some()
            || !self.markup_target_ready(preview.target)
        {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .justify_center()
                .text_size(px(12.))
                .children(
                    [
                        ("Arrow", Tool::Arrow, Color::Red),
                        ("Rectangle", Tool::Rectangle, Color::Red),
                        ("Red", Tool::Arrow, Color::Red),
                        ("Blue", Tool::Arrow, Color::Blue),
                        ("Yellow", Tool::Arrow, Color::Yellow),
                    ]
                    .map(|(label, tool, color)| {
                        let view = view.clone();
                        clickable(label)
                            .debug_selector(move || format!("preview-{label}"))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(theme::hover())
                            .text_color(theme::text())
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                view.update(cx, |view, cx| {
                                    view.annotate_with(tool, color, window, cx);
                                });
                            })
                            .child(label)
                    }),
                )
                .into_any_element(),
        )
    }

    fn preview_caption(preview: &Preview, view: &Entity<Self>) -> AnyElement {
        let dismiss = view.clone();
        let dismiss_keys = view.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .id("preview-caption")
                            .debug_selector(|| "preview-caption".into())
                            .truncate()
                            .text_sm()
                            .text_color(theme::text())
                            .child(preview.name.clone()),
                    )
                    .child(div().text_xs().text_color(theme::muted()).child(format!(
                        "{} · {}×{}",
                        theme::bytes(preview.size),
                        preview.width,
                        preview.height
                    ))),
            )
            .child(
                clickable("preview-close")
                    .debug_selector(|| "preview-close".into())
                    .flex_none()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_xs()
                    .text_color(theme::muted())
                    .hover(|button| button.bg(theme::hover()).text_color(theme::text()))
                    .focusable()
                    .tab_index(0)
                    .on_key_down(move |event, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            dismiss_keys.update(cx, |v, cx| v.close_preview(window, cx));
                        }
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        dismiss.update(cx, |v, cx| v.close_preview(window, cx));
                    })
                    .child("Close"),
            )
            .into_any_element()
    }

    fn preview_panel(
        &self,
        preview: &Preview,
        picture: AnyElement,
        w: f32,
        vw: f32,
        view: &Entity<Self>,
    ) -> AnyElement {
        div()
            .id("preview-panel")
            .debug_selector(|| "preview-panel".into())
            .occlude()
            .flex_none()
            .w(px((w + 24.).max(620.).min((vw - 32.).max(1.))))
            .p_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .rounded(px(12.))
            .bg(theme::raised())
            .text_color(theme::text())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Self::preview_caption(preview, view))
            .child(picture)
            .children(preview.error.clone().map(|error| {
                div()
                    .w_full()
                    .text_xs()
                    .text_color(theme::danger())
                    .child(error)
            }))
            .child(div().max_w(px((vw - 56.).max(1.))).children(
                if let Some(markup) = &self.attaching.markup {
                    Some(markup.toolbar.clone().into_any_element())
                } else {
                    self.annotation_tools(preview, view)
                },
            ))
            .into_any_element()
    }

    /// The image over the window, when one is open.
    pub(super) fn preview_overlay(
        &mut self,
        window: &mut Window,
        view: &Entity<Self>,
    ) -> Option<AnyElement> {
        if std::mem::take(&mut self.attaching.refocus_preview) {
            self.attaching.focus.focus(window);
        }
        let preview = self.attaching.preview.as_ref()?;
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
        let (w, h) = fit(preview.width, preview.height, vw - 96., vh - 120.);
        let image = preview.image.as_ref().or(preview.thumb.as_ref());
        let close = view.clone();
        let keys = view.clone();
        let picture = div()
            .id("preview-image")
            .debug_selector(|| "preview-image".into())
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(theme::panel())
            .shadow_lg()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when_some(self.attaching.markup.as_ref(), |picture, markup| {
                picture.child(markup.editor.clone())
            })
            .when(self.attaching.markup.is_none(), |picture| {
                picture.children(
                    image.map(|image| img(image.clone()).w(px(w)).h(px(h)).rounded(px(10.))),
                )
            });
        let panel = self.preview_panel(preview, picture.into_any_element(), w, vw, view);
        let scrim = div()
            .id("preview")
            .overflow_y_scroll()
            .py_4()
            .debug_selector(|| "preview".into())
            .track_focus(&self.attaching.focus)
            .w(px(vw))
            .h(px(vh))
            .flex()
            .flex_col()
            .items_center()
            .bg(gpui::black().opacity(0.72))
            .on_key_down(move |e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" || e.keystroke.key == "space" {
                    keys.update(cx, |v, cx| v.close_preview(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                close.update(cx, |v, cx| v.close_preview(window, cx));
            })
            .child(div().flex_1().min_h_0())
            .child(panel)
            .child(div().flex_1().min_h_0());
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
    let scale = (max_w / w).min(max_h / h).clamp(0., 1.);
    (w * scale, h * scale)
}

/// One chip: a slim pill with the image, its name, and its size, or
/// what keeps it from going.
fn chip(p: &Pending, view: &Entity<SessionView>, locked: bool) -> AnyElement {
    let key = p.key;
    let group: gpui::SharedString = format!("attachment-{key}").into();
    let failed = matches!(p.state, Upload::Failed(_));
    let detail = match &p.state {
        Upload::Preparing => "Preparing".to_string(),
        Upload::Uploading(percent) => format!("{percent}%"),
        Upload::Local | Upload::Ready(_) => theme::bytes(p.size),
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
    if failed && !locked {
        let retry = view.clone();
        pill = pill.child(
            chip_button(
                ElementId::NamedInteger("attachment-retry".into(), key),
                Icon::RotateCw,
            )
            .on_click(move |_, _, cx| retry.update(cx, |v, cx| v.retry_attachment(key, cx))),
        );
    }
    pill.when(!locked, |pill| {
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
    })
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

    fn redraw(cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
    }

    #[gpui::test]
    fn program_source_open_starts_collapsed_result_thumbnails(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let view = cx.new(|cx| {
            SessionView::with_feed(
                "test".into(),
                "program-image".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        let events = include_str!("../terminal_demo/programs.jsonl")
            .lines()
            .map(|line| {
                let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                if value["seq"] == 6 {
                    value["message"]["attachments"] = serde_json::json!([{
                        "ref":"program-shot", "name":"Nested screenshot", "mime":"image/png",
                        "width":80, "height":60
                    }]);
                }
                super::super::Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_value(value).unwrap(),
                )))
            })
            .collect();
        view.update(cx, |view, cx| {
            view.apply(events, cx);
            assert!(view.attaching.thumbs.is_empty());
            assert!(!view.attaching.loading);
            view.inspect_program(super::super::Key::top(0, 2), true, cx);
            assert!(matches!(
                view.attaching.thumbs.get("program-shot"),
                Some(Loaded::Loading)
            ));
            assert!(
                view.attaching.loading,
                "source inspection must start image loading"
            );
        });
        drop(tx);
    }

    #[gpui::test]
    fn tool_screenshot_expansion_and_lightbox(cx: &mut gpui::TestAppContext) {
        use super::super::{Followed, Key};
        use ev_client::Signal;
        use serde_json::json;
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "test".into(),
                "test".into(),
                ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                    "test",
                ),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        let values = [
            json!({"type":"session", "session":{"id":"test", "cwd":"/tmp"}}),
            json!({"type":"turn.start", "turn_start":{"id":"t"}}),
            json!({"type":"message", "message":{"role":"assistant", "tool_calls":[{"id":"shot", "name":"browser", "arguments":{}}]}}),
            json!({"type":"message", "message":{"role":"tool", "tool_call_id":"shot", "text":"Captured", "attachments":[{"ref":"first", "name":"First screenshot", "mime":"image/png", "width":80, "height":60}, {"ref":"abc", "name":"Browser screenshot", "mime":"image/png", "width":800, "height":600}]}}),
        ];
        let batch = values
            .into_iter()
            .enumerate()
            .map(|(seq, mut v)| {
                v["seq"] = (seq + 1).into();
                v["time"] = "2026-10-18T10:00:00Z".into();
                Followed::Signal(Signal::Event(Box::new(serde_json::from_value(v).unwrap())))
            })
            .collect();
        let key = view.update(cx, |v, cx| {
            v.apply(batch, cx);
            assert!(
                v.attaching.thumbs.is_empty(),
                "collapsed screenshot must not decode"
            );
            let entry = v
                .transcript
                .entries
                .iter()
                .position(|e| matches!(e, ev_protocol::Entry::Turn(_)))
                .unwrap();
            v.folds.open.insert(entry);
            v.relayout_from(false, 0);
            Key::top(entry, 0)
        });
        cx.simulate_resize(gpui::size(px(1200.), px(800.)));
        view.update(cx, |v, cx| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(8, 6)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let thumb = images::decode_thumb(bytes.get_ref()).unwrap();
            v.attaching
                .thumbs
                .insert("abc".into(), Loaded::Ready(thumb));
            v.toggle(key, cx);
        });
        redraw(cx);
        // the row number is presentation-only; find the screenshot in the small fixture.
        let shots = [
            "shot-0-1", "shot-1-1", "shot-2-1", "shot-3-1", "shot-4-1", "shot-5-1",
        ];
        let bounds = shots
            .iter()
            .find_map(|id| cx.debug_bounds(id))
            .expect("expanded screenshot");
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        view.update(cx, |v, _| {
            let preview = v.attaching.preview.as_ref().expect("lightbox");
            assert_eq!(preview.name, "Browser screenshot");
            assert!(preview.thumb.is_some());
            assert_eq!((preview.width, preview.height), (800, 600));
        });
        cx.update(|window, cx| view.update(cx, |v, cx| v.close_preview(window, cx)));
        view.update(cx, |v, cx| v.toggle(key, cx));
        redraw(cx);
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        view.update(cx, |v, _| {
            assert!(!v.folds.calls.contains(&key));
            assert!(
                v.attaching.preview.is_none(),
                "collapsed image has no click target"
            );
            assert!(
                v.attaching.thumb("abc").is_some(),
                "folding retains the thumbnail"
            );
        });
        view.update(cx, |v, cx| v.toggle(key, cx));
        redraw(cx);
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        view.update(cx, |v, _| {
            assert_eq!(
                v.attaching.preview.as_ref().unwrap().name,
                "Browser screenshot"
            );
        });
    }

    #[gpui::test]
    async fn screenshot_completion_redraws_cached_transcript(cx: &mut gpui::TestAppContext) {
        let (client, requests) = blob_server();
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "child".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(1200.), px(800.)));
        view.update(cx, |v, cx| {
            v.apply(child_screenshot_events(), cx);
            let entry = v
                .transcript
                .entries
                .iter()
                .position(|e| matches!(e, ev_protocol::Entry::Turn(_)))
                .unwrap();
            v.folds.open.insert(entry);
            v.folds.calls.insert(super::super::Key::top(entry, 0));
            v.relayout_from(false, 0);
            cx.notify();
        });
        cx.run_until_parked();
        let before = view.read_with(cx, |v, cx| {
            assert!(v.attaching.thumbs.is_empty());
            v.panes.transcript_renders(cx)
        });
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |v, cx| v.panes.transcript_renders(cx)),
            before,
            "an unchanged frame must reuse the transcript pane"
        );
        view.update(cx, |v, cx| {
            v.want_tool_thumbs();
            v.load_thumbs(cx);
        });
        wait_for_image(&view, cx, false).await;
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(v.attaching.thumb("abc").is_some());
            assert!(
                v.panes.transcript_renders(cx) > before,
                "thumbnail completion must invalidate the cached transcript"
            );
        });
        assert_eq!(
            requests.try_recv().unwrap(),
            "GET /v1/sessions/child/blobs/abc HTTP/1.1\r\n"
        );
        assert!(requests.try_recv().is_err(), "completion must not refetch");
    }

    fn blob_server() -> (ev_client::Client, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(8, 6)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < until {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(1)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                if request.contains("/blobs/") && tx.send(request).is_err() {
                    break;
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.get_ref().len()
                )
                .unwrap();
                stream.write_all(bytes.get_ref()).unwrap();
            }
        });
        (client, rx)
    }

    struct ChildShot {
        view: Entity<SessionView>,
        key: super::super::Key,
        attachment: Attachment,
    }

    impl gpui::Render for ChildShot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            cards::thumbnail(0, 0, self.key, &(&self.attachment, None), &self.view)
        }
    }

    async fn wait_for_image(
        view: &Entity<SessionView>,
        cx: &mut gpui::VisualTestContext,
        full: bool,
    ) {
        for _ in 0..200 {
            cx.run_until_parked();
            let ready = view.read_with(cx, |v, _| {
                if full {
                    v.attaching
                        .preview
                        .as_ref()
                        .is_some_and(|p| p.image.is_some())
                } else {
                    v.attaching.thumb("abc").is_some()
                }
            });
            if ready {
                return;
            }
            // the test executor's virtual timers do not wait for real socket I/O.
            cx.background_executor
                .spawn(async {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                })
                .await;
        }
        panic!("image did not load");
    }

    fn child_screenshot_events() -> Vec<super::super::Followed> {
        use super::super::Followed;
        use ev_client::Signal;
        use serde_json::json;
        let events = [
            json!({"type":"session", "session":{"id":"child", "cwd":"/tmp"}}),
            json!({"type":"turn.start", "turn_start":{"id":"t"}}),
            json!({"type":"message", "message":{"role":"assistant", "tool_calls":[{"id":"shot", "name":"browser", "arguments":{}}]}}),
            json!({"type":"message", "message":{"role":"tool", "tool_call_id":"shot", "text":"Captured", "attachments":[{"ref":"abc", "name":"Child screenshot", "mime":"image/png", "width":80, "height":60}]}}),
        ];
        events
            .into_iter()
            .enumerate()
            .map(|(i, mut v)| {
                v["seq"] = (i + 1).into();
                v["time"] = "2026-10-18T10:00:00Z".into();
                Followed::Signal(Signal::Event(Box::new(serde_json::from_value(v).unwrap())))
            })
            .collect()
    }

    async fn child_screenshot_origin(cx: &mut gpui::TestAppContext, remote: bool, late: bool) {
        use super::super::Key;
        let (parent, parent_requests) = blob_server();
        let (other, other_requests) = blob_server();
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            let clients = crate::subagent::Clients::default();
            clients.borrow_mut().insert("remote".into(), other);
            SessionView::with_feed("local".into(), "parent".into(), parent, clients, rx, cx)
        });
        let mut batch = child_screenshot_events();
        let mut arrival = batch.pop();
        let key = view.update(cx, |v, cx| {
            let mut child = crate::subagent::Child::new(
                if remote { "remote" } else { "local" }.into(),
                "child".into(),
            );
            if !late {
                batch.push(arrival.take().unwrap());
            }
            child.apply(batch);
            let entry = child
                .transcript
                .entries
                .iter()
                .position(|e| matches!(e, ev_protocol::Entry::Turn(_)))
                .unwrap();
            let key = Key {
                call: Some((0, 0)),
                entry,
                item: 0,
            };
            v.children.insert((0, 0), child);
            v.want_tool_thumbs();
            assert!(v.attaching.wanted.is_empty());
            assert!(v.attaching.thumbs.is_empty());
            v.folds.calls.insert(key);
            v.want_tool_thumbs();
            v.load_thumbs(cx);
            if late {
                v.child_changed((0, 0), vec![arrival.take().unwrap()], cx);
            }
            key
        });
        wait_for_image(&view, cx, false).await;
        let requests = if remote {
            &other_requests
        } else {
            &parent_requests
        };
        assert_eq!(
            requests.try_recv().expect("thumbnail request"),
            "GET /v1/sessions/child/blobs/abc HTTP/1.1\r\n"
        );
        assert!(view.read_with(cx, |v, _| v.attaching.thumb("abc").is_some()));
        cx.update(|window, cx| {
            window.replace_root(cx, |_, _| ChildShot {
                view: view.clone(),
                key,
                attachment: Attachment {
                    reference: "abc".into(),
                    name: "Child screenshot".into(),
                    mime: "image/png".into(),
                    width: 80,
                    height: 60,
                    size: 0,
                },
            });
        });
        redraw(cx);
        let bounds = cx
            .debug_bounds("shot-0-0")
            .expect("child screenshot click target");
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        wait_for_image(&view, cx, true).await;
        assert_eq!(
            requests.try_recv().expect("lightbox request"),
            "GET /v1/sessions/child/blobs/abc HTTP/1.1\r\n"
        );
        assert!(view.read_with(cx, |v, _| {
            v.attaching.preview.as_ref().unwrap().image.is_some()
        }));
        if remote {
            assert!(parent_requests.try_recv().is_err());
        }
    }

    #[gpui::test]
    async fn same_machine_child_screenshot_origin(cx: &mut gpui::TestAppContext) {
        child_screenshot_origin(cx, false, false).await;
    }

    #[gpui::test]
    async fn remote_child_screenshot_origin(cx: &mut gpui::TestAppContext) {
        child_screenshot_origin(cx, true, false).await;
    }

    #[gpui::test]
    async fn expanded_child_screenshot_arrival(cx: &mut gpui::TestAppContext) {
        child_screenshot_origin(cx, true, true).await;
    }

    #[test]
    fn preview_metadata_cannot_force_an_image_outside_its_available_box() {
        for (width, height, max_w, max_h) in [
            (40_000, 200, 584., 780.),
            (200, 40_000, 584., 300.),
            (2048, 2048, 30., 20.),
        ] {
            let (w, h) = fit(width, height, max_w, max_h);
            assert!(w <= max_w && h <= max_h, "{w}x{h} exceeds {max_w}x{max_h}");
            assert!(w > 0. && h > 0.);
        }
        assert_eq!(fit(800, 600, -20., 0.), (0., 0.));
    }

    #[test]
    fn previews_fit_the_window_at_two_pixels_a_point() {
        assert_eq!(fit(800, 600, 1000., 1000.), (400., 300.));
        assert_eq!(fit(4000, 2000, 1000., 1000.), (1000., 500.));
        assert_eq!(fit(2000, 4000, 1000., 500.), (250., 500.));
    }
}
