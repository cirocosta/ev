//! Window ownership of a drawing and its asynchronous attachment upload.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_host::{Button, Event, Key, KeyState, Modifiers, code};
use ev_live::UploadError;
use ev_protocol::Attachment;
use ev_ui::{EventCx, Id, Ui};

use crate::app::Desk;
use crate::attach_ops::icon_key;
use crate::canvas::{Action, Canvas, Destination, Exported, Save, Tool};
use crate::chrome::attach::ReadyImage;
use crate::pane_ops::Origin;
use crate::panes::Resource;
use crate::preview::Preview;
use crate::wiring::Mail;

static NEXT_CANVAS: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Exported(Result<Exported, String>),
    Uploaded(Result<Attachment, UploadError>, ev_live::SubmitBinding),
    Local(Result<Arc<ev_raster::prepare::Prepared>, String>),
    Glyphs(crate::canvas::WarmReply),
}

impl Desk {
    pub(crate) fn begin_home_canvas(&mut self, chip: u64) {
        if self.canvas.is_some() {
            return;
        }
        let Some((original, prepared)) = self.home_images.local_image(chip) else {
            return;
        };
        let name = self
            .home_images
            .chips()
            .iter()
            .find(|c| c.id == chip)
            .expect("local chip")
            .name
            .clone();
        let origin = (self.panes.command(), self.command_resource());
        let mut canvas = Canvas::at(
            origin,
            Destination::Home {
                owner: self.home_owner,
                original,
            },
            NEXT_CANVAS.fetch_add(1, Ordering::Relaxed),
        );
        canvas.load_local(name, &prepared, &self.pictures);
        self.canvas = Some(canvas);
        self.canvas_owned = true;
        self.again = true;
    }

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
        self.open_canvas_in(origin, None, None)
    }

    pub(crate) fn canvas_destination(&self, origin: Origin) -> Option<&ev_live::SessionKey> {
        if self.covered() || self.canvas.is_some() || !self.origin_live(origin) {
            return None;
        }
        let Resource::Session(serial) = origin.1? else {
            return None;
        };
        let tab = self.tabs.get(self.tabs.find_serial(serial)?)?;
        (!self.session_closed(&tab.key)).then_some(&tab.key)
    }

    pub(crate) fn open_photo_canvas(&mut self, origin: Origin, photo: Preview) -> bool {
        self.install_canvas(origin, Some((photo, None)), None)
    }

    pub(crate) fn begin_attachment_canvas(&mut self, tab_index: usize, chip: u64) {
        let Some(tab) = self.tabs.get(tab_index) else {
            return;
        };
        let key = tab.key.clone();
        let serial = tab.serial;
        let binding = self.wiring.hub().submit_binding(&key);
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let composer = &mut tab.data.composer;
        if composer.locked_chips().contains(&chip) {
            return;
        }
        if let Err(reason) = composer.attach.verify_ready_image(chip, &binding) {
            composer.say(reason);
            return;
        }
        let Some((attachment, original)) = composer.attach.ready_image(chip) else {
            return;
        };
        let photo = Preview {
            session: key,
            blob: attachment.reference.as_str().into(),
            name: attachment.name.as_str().into(),
            size: attachment.size,
            width: attachment.width,
            height: attachment.height,
        };
        let Some(origin) = self.resource_origin(Resource::Session(serial)) else {
            return;
        };
        self.open_canvas_in(origin, Some((photo, Some(original))), Some(binding));
    }

    fn open_canvas_in(
        &mut self,
        origin: Origin,
        photo: Option<(Preview, Option<ReadyImage>)>,
        owner: Option<ev_live::SubmitBinding>,
    ) -> bool {
        if self.expansion.blocked() {
            return false;
        }
        self.install_canvas(origin, photo, owner)
    }

    fn install_canvas(
        &mut self,
        origin: Origin,
        photo: Option<(Preview, Option<ReadyImage>)>,
        owner: Option<ev_live::SubmitBinding>,
    ) -> bool {
        let Some(key) = self.canvas_destination(origin).cloned() else {
            return false;
        };
        let hub = self.wiring.hub();
        let owner = owner.unwrap_or_else(|| hub.submit_binding(&key));
        if photo.is_none()
            && !owner.incarnation().is_some_and(|incarnation| {
                owner.matches_live_incarnation(incarnation) && hub.holds_binding(&owner)
            })
        {
            self.notify("Wait for the session to reconnect before opening a drawing.".into());
            return false;
        }
        let mut canvas = Canvas::new(origin, key, NEXT_CANVAS.fetch_add(1, Ordering::Relaxed));
        canvas.owner = Some(owner);
        if let Some((photo, replacing)) = photo {
            canvas.load_photo(photo, replacing, &self.pictures);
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
        if matches!(&canvas.destination, Destination::Home { owner, .. } if *owner == self.home_owner)
            && self.home_visible()
            && let Some(start) = &mut self.start
        {
            start.focus = true;
        } else if self.panes.command() == canvas.origin.0
            && self.origin_live(canvas.origin)
            && let Some(at) = canvas.key().and_then(|key| self.tabs.find(key))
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
        if matches!(event, Event::Focus(false)) && canvas.cancel_gesture() {
            cx.request_frame();
        }
        if canvas.editing_label() {
            canvas.label_input(cx, target, event);
            if matches!(event, Event::Key(_) | Event::Text(..)) {
                return true;
            }
        }
        // a stroke or editing key can follow the activation before a build.
        let activation = cx.primary_click().or_else(|| match event {
            Event::Key(key)
                if key.state == KeyState::Down
                    && !key.repeat
                    && matches!(key.key, Key::Enter | Key::Space)
                    && !(key.modifiers.ctrl() || key.modifiers.alt() || key.modifiers.meta()) =>
            {
                target
            }
            _ => None,
        });
        if let Some(id) = activation {
            if canvas.apply_click(id) {
                self.apply_canvas();
                cx.handled();
                cx.request_frame();
                return true;
            }
            if let Some(changed) = canvas.edit_click(id) {
                if changed {
                    cx.request_frame();
                }
                cx.handled();
                return true;
            }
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
                    if !key.repeat {
                        canvas.escape();
                    }
                    cx.handled();
                    cx.request_frame();
                } else if key.code == code::Z || matches!(key.key.base_char(), Some('z' | 'Z')) {
                    let changed = match key.modifiers {
                        Modifiers::META => canvas.undo(),
                        mods if mods == (Modifiers::META | Modifiers::SHIFT) => canvas.redo(),
                        _ => return true,
                    };
                    if changed {
                        cx.request_frame();
                    }
                    cx.handled();
                } else if key.modifiers.is_empty()
                    && matches!(key.key, Key::Backspace | Key::Delete)
                {
                    if !key.repeat && canvas.delete_selected() {
                        cx.request_frame();
                    }
                    cx.handled();
                } else if key.modifiers.is_empty()
                    && !key.repeat
                    && let Some(tool) = key.key.base_char().and_then(Tool::from_key)
                {
                    if canvas.choose_tool(tool) {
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
        canvas.sync_photo(&self.pictures, self.wiring.hub());
        match canvas.declare(ui, &self.styles, &mut self.float_marks, &*self.cx.shaper) {
            Some(Action::Apply) => self.apply_canvas(),
            Some(Action::RetryImage) => {
                canvas.retry_photo(&self.pictures);
                self.again = true;
            }
            None => {}
        }
        if let Some(canvas) = &mut self.canvas
            && let Some(job) = canvas.glyph_job(&self.cx.atlas, &self.cx.shaper)
        {
            let ticket = canvas.ticket;
            let inbox = Arc::clone(&self.inbox);
            let waker = self.cx.waker.clone();
            self.wiring.hub().compute(
                move || job.run(),
                move |reply| {
                    inbox.push(Mail::Canvas(ticket, Answer::Glyphs(reply)), &waker);
                },
            );
        }
    }

    fn apply_canvas(&mut self) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        if !canvas.can_apply() {
            return;
        }
        if !self.canvas_is_live(canvas) {
            self.close_canvas();
            return;
        }
        if !self.canvas_target_ready() {
            return;
        }
        let canvas = self.canvas.as_mut().expect("current drawing");
        canvas.clear_selection();
        if let Save::Failed {
            retry: Some(export),
            ..
        } = std::mem::take(&mut canvas.save)
        {
            self.upload_canvas(export);
            return;
        }
        canvas.save = Save::Exporting;
        let ticket = canvas.ticket;
        let work = canvas.export_job(Arc::clone(&self.cx.shaper));
        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        self.wiring.hub().compute(work, move |result| {
            inbox.push(Mail::Canvas(ticket, Answer::Exported(result)), &waker);
        });
        self.again = true;
    }

    fn upload_canvas(&mut self, export: Exported) {
        let Some(canvas) = &mut self.canvas else {
            return;
        };
        if matches!(canvas.destination, Destination::Home { .. }) {
            let ticket = canvas.ticket;
            let inbox = Arc::clone(&self.inbox);
            let waker = self.cx.waker.clone();
            canvas.save = Save::Exporting;
            self.wiring.hub().compute(
                move || ev_raster::prepare::prepare(&export.image.bytes).map(Arc::new),
                move |answer| {
                    inbox.push(Mail::Canvas(ticket, Answer::Local(answer)), &waker);
                },
            );
            return;
        }
        let key = canvas.key().expect("session drawing").clone();
        let current = self.wiring.hub().submit_binding(&key);
        let Some(binding) = canvas
            .owner
            .as_ref()
            .filter(|owner| owner.same_owner(&current))
            .cloned()
        else {
            canvas.save = Save::Failed {
                why: "The session owner changed; this drawing cannot be uploaded.".into(),
                retry: None,
            };
            self.again = true;
            return;
        };
        let image = export.image.clone();
        canvas.save = Save::Uploading(export);
        let ticket = canvas.ticket;
        let inbox = Arc::clone(&self.inbox);
        let waker = self.cx.waker.clone();
        let sent = binding.clone();
        self.wiring.hub().upload_bound(
            &key,
            image,
            binding,
            |_| {},
            move |result| {
                inbox.push(Mail::Canvas(ticket, Answer::Uploaded(result, sent)), &waker);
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
        if let Answer::Glyphs(reply) = answer {
            let canvas = self.canvas.as_mut().expect("current drawing");
            canvas.glyph_reply(&reply, self.cx.atlas.epoch());
            // A stale reply still releases the reservation for the next edit.
            self.again = true;
            return;
        }
        if !self.canvas_target_ready() {
            return;
        }
        let current_owner = self
            .canvas
            .as_ref()
            .and_then(|canvas| canvas.key())
            .map(|key| self.wiring.hub().submit_binding(key));
        let canvas = self.canvas.as_mut().expect("current drawing");
        match answer {
            Answer::Exported(result) if matches!(canvas.save, Save::Exporting) => match result {
                Ok(export) => self.upload_canvas(export),
                Err(why) => canvas.save = Save::Failed { why, retry: None },
            },
            Answer::Local(result) if matches!(canvas.save, Save::Exporting) => {
                let Destination::Home { original, .. } = &canvas.destination else {
                    return;
                };
                match result {
                    Ok(prepared) => {
                        let reply = self.home_images.replace_local(original, prepared);
                        self.home_image_notice = None;
                        self.home_reply(reply);
                        self.close_canvas();
                    }
                    Err(why) => canvas.save = Save::Failed { why, retry: None },
                }
            }
            Answer::Uploaded(result, binding) if matches!(canvas.save, Save::Uploading(_)) => {
                let Save::Uploading(export) = std::mem::take(&mut canvas.save) else {
                    unreachable!("the canvas is uploading")
                };
                match result {
                    Ok(attachment)
                        if current_owner
                            .as_ref()
                            .is_some_and(|current| binding.same_owner(current)) =>
                    {
                        self.finish_canvas_upload(export, attachment, binding);
                    }
                    Ok(_) => {
                        canvas.save = Save::Failed {
                            why: "The session owner changed; retry the image.".into(),
                            retry: Some(export),
                        }
                    }
                    Err(error) => {
                        canvas.save = Save::Failed {
                            why: error.to_string(),
                            retry: Some(export),
                        };
                    }
                }
            }
            _ => return,
        }
        self.again = true;
    }

    fn canvas_target_ready(&mut self) -> bool {
        let Some(canvas) = &self.canvas else {
            return false;
        };
        if let Destination::Home { owner, original } = &canvas.destination {
            return *owner == self.home_owner && self.home_images.still_local(original);
        }
        if canvas
            .owner
            .as_ref()
            .is_none_or(|owner| !self.wiring.hub().holds_binding(owner))
        {
            let canvas = self.canvas.as_mut().expect("current drawing");
            canvas.save = Save::Failed {
                why: "The session owner changed; this drawing cannot be uploaded.".into(),
                retry: None,
            };
            self.again = true;
            return false;
        }
        let Some(original) = canvas.replacing() else {
            return true;
        };
        if let Some(at) = canvas.key().and_then(|key| self.tabs.find(key))
            && let Some(tab) = self.tabs.get_mut(at)
            && canvas.origin.1 == Some(Resource::Session(tab.serial))
        {
            let composer = &mut tab.data.composer;
            if !composer.locked_chips().contains(&original.id)
                && composer.attach.still_ready(original)
            {
                return true;
            }
            composer.say("This attachment changed while you were annotating it.");
        }
        self.close_canvas();
        false
    }

    fn finish_canvas_upload(
        &mut self,
        export: Exported,
        mut attachment: Attachment,
        binding: ev_live::SubmitBinding,
    ) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        attachment.name = export.image.name;
        if let Some(at) = canvas.key().and_then(|key| self.tabs.find(key))
            && let Some(tab) = self.tabs.get_mut(at)
            && canvas.origin.1 == Some(Resource::Session(tab.serial))
        {
            let chips = &mut tab.data.composer.attach;
            if let Some(original) = canvas.replacing() {
                if let Some(chip) = chips.replace_image(original, attachment, binding) {
                    let key = icon_key(original.id);
                    let pictures = self.pictures.store();
                    chip.icon = export.icon.is_some_and(|icon| {
                        pictures
                            .insert_rgba(key, icon.width, icon.height, icon.rgba)
                            .is_ok()
                    });
                    if !chip.icon {
                        pictures.remove(key);
                    }
                }
            } else {
                chips.ready_drawing(attachment, binding);
            }
        }
        self.close_canvas();
    }

    fn canvas_is_live(&self, canvas: &Canvas) -> bool {
        match &canvas.destination {
            Destination::Session(key) => {
                self.origin_live(canvas.origin) && !self.session_closed(key)
            }
            Destination::Home { owner, original } => {
                self.home_visible()
                    && *owner == self.home_owner
                    && self.home_images.still_local(original)
            }
        }
    }
}
