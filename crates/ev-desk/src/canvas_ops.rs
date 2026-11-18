//! Window ownership of a drawing and its asynchronous attachment upload.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_host::{Button, Event, Key, KeyState};
use ev_live::{Image, UploadError};
use ev_protocol::Attachment;
use ev_ui::{EventCx, Id, Ui};

use crate::app::Desk;
use crate::canvas::{Action, Canvas, Save};
use crate::pane_ops::Origin;
use crate::panes::Resource;
use crate::preview::Preview;
use crate::wiring::Mail;

static NEXT_CANVAS: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Exported(Result<Image, String>),
    Uploaded(Result<Attachment, UploadError>),
}

impl Desk {
    pub(crate) fn begin_canvas(&mut self, tab_index: usize) -> bool {
        let Some(tab) = self.tabs.get(tab_index) else {
            return false;
        };
        let Some(origin) = self.resource_origin(Resource::Session(tab.serial)) else {
            return false;
        };
        if self.panes.command() != origin.0 {
            return false;
        }
        self.open_canvas_in(origin, None)
    }

    pub(crate) fn canvas_destination(&self, origin: Origin) -> Option<&ev_live::SessionKey> {
        if self.covered()
            || self.expansion.blocked()
            || self.canvas.is_some()
            || !self.origin_live(origin)
        {
            return None;
        }
        let Resource::Session(serial) = origin.1? else {
            return None;
        };
        let tab = self.tabs.get(self.tabs.find_serial(serial)?)?;
        (!self.session_closed(&tab.key)).then_some(&tab.key)
    }

    pub(crate) fn open_photo_canvas(&mut self, origin: Origin, photo: Preview) -> bool {
        self.open_canvas_in(origin, Some(photo))
    }

    fn open_canvas_in(&mut self, origin: Origin, photo: Option<Preview>) -> bool {
        let Some(key) = self.canvas_destination(origin).cloned() else {
            return false;
        };
        let mut canvas = Canvas::new(origin, key, NEXT_CANVAS.fetch_add(1, Ordering::Relaxed));
        if let Some(photo) = photo {
            canvas.load_photo(photo, &self.pictures);
        }
        self.canvas = Some(canvas);
        self.canvas_owned = true;
        self.again = true;
        true
    }

    fn close_canvas(&mut self) {
        let Some(canvas) = self.canvas.take() else {
            return;
        };
        canvas.drop_photo(&self.pictures);
        if self.panes.command() == canvas.origin.0
            && self.origin_live(canvas.origin)
            && let Some(at) = self.tabs.find(&canvas.key)
            && let Some(tab) = self.tabs.get_mut(at)
            && canvas.origin.1 == Some(Resource::Session(tab.serial))
        {
            tab.data.composer.focus();
        }
        self.canvas_owned = true;
        self.again = true;
    }

    pub(crate) fn canvas_owns_event(&self, event: &Event) -> bool {
        (self.canvas_owned || self.canvas.is_some())
            && matches!(
                event,
                Event::Pointer(_)
                    | Event::Scroll(_)
                    | Event::Magnify(_)
                    | Event::Key(_)
                    | Event::Text(..)
                    | Event::FilesDropped { .. }
            )
    }

    /// Returns true when pane-level input must stay out of the sheet.
    /// Controls inside the modal still receive their normal toolkit input.
    pub(crate) fn canvas_input(
        &mut self,
        cx: &mut EventCx,
        target: Option<Id>,
        event: &Event,
    ) -> bool {
        let Some(canvas) = &mut self.canvas else {
            return false;
        };
        if matches!(event, Event::Focus(false)) && canvas.cancel_stroke() {
            cx.request_frame();
        }
        match event {
            Event::Pointer(p) if p.button.is_none_or(|button| button == Button::Left) => {
                if canvas.pointer(target, p) {
                    cx.handled();
                    cx.request_frame();
                }
            }
            Event::Key(key) if key.state == KeyState::Down => {
                if key.key == Key::Escape {
                    if !key.repeat && !canvas.cancel_stroke() {
                        canvas.cancel = true;
                    }
                    cx.handled();
                    cx.request_frame();
                } else if (key.key == Key::char('z') || key.code == ev_host::code::Z)
                    && key.modifiers == ev_host::Modifiers::META
                {
                    if canvas.undo() {
                        cx.request_frame();
                    }
                    cx.handled();
                }
            }
            _ => {}
        }
        true
    }

    pub(crate) fn reconcile_canvas(&mut self, ui: &Ui) {
        if self
            .canvas
            .as_ref()
            .is_some_and(|canvas| canvas.cancelled(ui) || !self.canvas_is_live(canvas))
        {
            self.close_canvas();
        }
    }

    pub(crate) fn declare_canvas(&mut self, ui: &mut Ui) {
        self.reconcile_canvas(ui);
        let Some(canvas) = &mut self.canvas else {
            return;
        };
        canvas.sync_photo(&self.pictures);
        match canvas.declare(ui, &self.styles) {
            Some(Action::Undo) => self.again |= canvas.undo(),
            Some(Action::Apply) => self.apply_canvas(),
            Some(Action::RetryImage) => {
                canvas.retry_photo(&self.pictures);
                self.again = true;
            }
            None => {}
        }
    }

    fn apply_canvas(&mut self) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        if !self.canvas_is_live(canvas) {
            self.close_canvas();
            return;
        }
        let canvas = self.canvas.as_mut().expect("current drawing");
        if !canvas.can_apply() {
            return;
        }
        if let Save::Failed {
            image: Some(image), ..
        } = std::mem::take(&mut canvas.save)
        {
            self.upload_canvas(image);
            return;
        }
        canvas.save = Save::Exporting;
        let ticket = canvas.ticket;
        let work = canvas.export_job();
        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        self.wiring.hub().compute(work, move |result| {
            inbox.push(Mail::Canvas(ticket, Answer::Exported(result)), &waker);
        });
        self.again = true;
    }

    fn upload_canvas(&mut self, image: Image) {
        let Some(canvas) = &mut self.canvas else {
            return;
        };
        canvas.save = Save::Uploading(image.clone());
        let ticket = canvas.ticket;
        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        self.wiring.hub().upload(
            &canvas.key,
            image,
            |_| {},
            move |result| {
                inbox.push(Mail::Canvas(ticket, Answer::Uploaded(result)), &waker);
            },
        );
        self.again = true;
    }

    pub(crate) fn canvas_answer(&mut self, ticket: u64, answer: Answer) {
        let Some(canvas) = self
            .canvas
            .as_ref()
            .filter(|canvas| canvas.ticket == ticket)
        else {
            return;
        };
        if !self.canvas_is_live(canvas) {
            self.close_canvas();
            return;
        }
        let canvas = self.canvas.as_mut().expect("current drawing");
        match (&canvas.save, answer) {
            (Save::Exporting, Answer::Exported(Ok(image))) => self.upload_canvas(image),
            (Save::Exporting, Answer::Exported(Err(why))) => {
                canvas.save = Save::Failed { why, image: None };
            }
            (Save::Uploading(image), Answer::Uploaded(Err(error))) => {
                canvas.save = Save::Failed {
                    why: error.to_string(),
                    image: Some(image.clone()),
                };
            }
            (Save::Uploading(image), Answer::Uploaded(Ok(mut attachment))) => {
                attachment.name.clone_from(&image.name);
                if let Some(at) = self.tabs.find(&canvas.key)
                    && let Some(tab) = self.tabs.get_mut(at)
                    && canvas.origin.1 == Some(Resource::Session(tab.serial))
                {
                    tab.data.composer.attach.ready_drawing(attachment);
                }
                self.close_canvas();
            }
            _ => return,
        }
        self.again = true;
    }

    fn canvas_is_live(&self, canvas: &Canvas) -> bool {
        self.origin_live(canvas.origin) && !self.session_closed(&canvas.key)
    }
}
