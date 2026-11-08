//! Draft-origin setups keep one composer and one frozen first input.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ev_gui::{Context, Entity};

use super::{Root, State};
use crate::session::SessionView;

#[cfg(test)]
#[path = "starting_origin_tests.rs"]
mod tests;

impl Root {
    pub(in crate::root) fn preparing_composer(
        &self,
        machine: &str,
        id: &str,
    ) -> Option<Entity<SessionView>> {
        self.setups.iter().find_map(|setup| {
            (setup.machine == machine && (setup.id == id || setup.session.as_deref() == Some(id)))
                .then(|| setup.origin.as_ref().map(|origin| origin.view.clone()))
                .flatten()
        })
    }

    pub(super) fn send_origin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(setup) = self.setup(id) else { return };
        if setup.cancel.is_some() {
            return;
        }
        let (Some(session), Some(origin)) = (&setup.session, &setup.origin) else {
            return;
        };
        if origin.uploaded.len() == origin.images.len() {
            self.transfer_origin_canvas(id, cx);
            return;
        }
        let remaining = origin.images[origin.uploaded.len()..].to_vec();
        let (client, session) = (setup.client.clone(), session.clone());
        let flag = Arc::new(AtomicBool::new(false));
        setup.cancel = Some(flag.clone());
        self.set_setup(
            id,
            State::Sending,
            "Uploading screenshots for the first message",
            cx,
        );
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            for image in remaining {
                if flag.load(Ordering::Relaxed) { return; }
                let (client, session) = (client.clone(), session.clone());
                let result = cx.background_executor().spawn(async move {
                    let mut attachment = client.upload(&session, image.prepared.mime, &image.prepared.bytes, &mut |_| {})?;
                    attachment.name = image.name;
                    Ok::<_, ev_client::Error>(attachment)
                }).await;
                let current = this.update(cx, |root, cx| {
                    let Some(setup) = root.setup(&id) else { return false };
                    if !setup.cancel.as_ref().is_some_and(|current| Arc::ptr_eq(current, &flag)) || flag.load(Ordering::Relaxed) {
                        return false;
                    }
                    match result {
                        Ok(attachment) => {
                            setup.origin.as_mut().expect("upload origin").uploaded.push(attachment);
                            true
                        }
                        Err(error) => {
                            setup.cancel = None;
                            root.set_setup(&id, State::Failed, &format!("Could not upload the first message's screenshot: {error}. Retry retains completed uploads."), cx);
                            false
                        }
                    }
                });
                if !current.unwrap_or(false) { return; }
            }
            let _ = this.update(cx, |root, cx| {
                let Some(setup) = root.setup(&id) else { return };
                if setup.cancel.as_ref().is_some_and(|current| Arc::ptr_eq(current, &flag)) && !flag.load(Ordering::Relaxed) {
                    setup.cancel = None;
                    root.transfer_origin_canvas(&id, cx);
                }
            });
        }).detach();
    }

    fn transfer_origin_canvas(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(setup) = self.setup(id) else { return };
        let (Some(session), Some(origin)) = (&setup.session, &mut setup.origin) else {
            return;
        };
        let Some(index) = origin
            .canvases
            .iter()
            .position(|canvas| canvas.receipt.is_none())
        else {
            self.submit_origin(id, cx);
            return;
        };
        let canvas = &mut origin.canvases[index];
        if !canvas.uploaded
            && let Some(attachment) = canvas.attachment.and_then(|key| {
                origin
                    .images
                    .iter()
                    .position(|image| {
                        image.key == key && image.prepared.bytes == canvas.prepared.bytes
                    })
                    .and_then(|index| origin.uploaded.get(index))
            })
        {
            let mut preview = attachment.clone();
            preview.name.clone_from(&canvas.save.scene.preview.name);
            canvas.save.scene.preview = preview;
            canvas.uploaded = true;
        }
        let canvas = canvas.clone();
        let (client, session) = (setup.client.clone(), session.clone());
        let flag = Arc::new(AtomicBool::new(false));
        setup.cancel = Some(flag.clone());
        self.set_setup(
            id,
            State::Sending,
            if canvas.uploaded {
                "Saving editable canvases before the first message"
            } else {
                "Uploading local canvas previews before the first message"
            },
            cx,
        );
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            if canvas.uploaded {
                let expected = canvas.save.scene.clone();
                let result = cx.background_executor().spawn(async move {
                    client.canvas_save(&session, &canvas.save)
                }).await;
                let _ = this.update(cx, |root, cx| {
                    let Some(setup) = root.setup(&id) else { return };
                    if !setup.cancel.as_ref().is_some_and(|current| Arc::ptr_eq(current, &flag)) || flag.load(Ordering::Relaxed) { return; }
                    setup.cancel = None;
                    match result {
                        Ok(scene) if scene == expected => {
                            setup.origin.as_mut().expect("canvas origin").canvases[index].receipt = Some(scene);
                            root.transfer_origin_canvas(&id, cx);
                        }
                        Ok(_) => root.set_setup(&id, State::Failed,
                            "Canvas save returned a different snapshot. Local work is retained; no first message was sent.", cx),
                        Err(error) => root.set_setup(&id, State::Failed,
                            &format!("Could not confirm the local canvas transfer: {error}. Retry retains the same scene, preview and save operation; no first message was sent."), cx),
                    }
                });
            } else {
                let result = cx.background_executor().spawn(async move {
                    let mut preview = client.upload(&session, canvas.prepared.mime, &canvas.prepared.bytes, &mut |_| {})?;
                    preview.name = canvas.save.scene.preview.name;
                    Ok::<_, ev_client::Error>(preview)
                }).await;
                let _ = this.update(cx, |root, cx| {
                    let Some(setup) = root.setup(&id) else { return };
                    if !setup.cancel.as_ref().is_some_and(|current| Arc::ptr_eq(current, &flag)) || flag.load(Ordering::Relaxed) { return; }
                    setup.cancel = None;
                    match result {
                        Ok(preview) => {
                            let canvas = &mut setup.origin.as_mut().expect("canvas origin").canvases[index];
                            canvas.save.scene.preview = preview;
                            canvas.uploaded = true;
                            root.transfer_origin_canvas(&id, cx);
                        }
                        Err(error) => root.set_setup(&id, State::Failed,
                            &format!("Could not upload the local canvas: {error}. Local scenes and the first message are retained for Retry."), cx),
                    }
                });
            }
        }).detach();
    }

    fn submit_origin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(setup) = self.setup(id) else { return };
        let (Some(session), Some(origin)) = (&setup.session, &setup.origin) else {
            return;
        };
        let Some(mut input) = setup.view.read(cx).queued.clone() else {
            self.activate_origin(id, cx);
            return;
        };
        input.attachments.clone_from(&origin.uploaded);
        let (client, session) = (setup.client.clone(), session.clone());
        let flag = Arc::new(AtomicBool::new(false));
        setup.cancel = Some(flag.clone());
        self.set_setup(id, State::Sending, "Sending the first message", cx);
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                client.submit(&session, &input)
            }).await;
            let _ = this.update(cx, |root, cx| {
                let Some(setup) = root.setup(&id) else { return };
                if !setup.cancel.as_ref().is_some_and(|current| Arc::ptr_eq(current, &flag))
                    || flag.load(Ordering::Relaxed)
                {
                    return;
                }
                setup.cancel = None;
                match result {
                    Ok(()) => root.activate_origin(&id, cx),
                    Err(error) => root.set_setup(id.as_str(), State::Failed,
                        &format!("Could not confirm the first message: {error}. Retry sends the same message; your next draft is unchanged."), cx),
                }
            });
        }).detach();
    }

    pub(super) fn activate_origin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(setup) = self.setup(id) else { return };
        let (Some(session), Some(origin)) = (&setup.session, &setup.origin) else {
            return;
        };
        let key = (setup.machine.clone(), session.clone());
        let source = origin.view.clone();
        // ensure_tab resolves pending setup identities before constructing a view.
        if self.retained.get(&key).is_some_and(|view| view != &source) {
            self.set_setup(
                id,
                State::Failed,
                "This session already has another open view; the original draft is retained.",
                cx,
            );
            return;
        }
        let setup = self.setup(id).expect("origin setup");
        let origin = setup.origin.take().expect("origin");
        let client = setup.client.clone();
        setup.view.update(cx, |view, _| view.queued = None);
        self.retained.insert(key.clone(), source.clone());
        source.update(cx, |view, cx| {
            view.bind_empty(&key.1, client, self.clients.clone(), &origin, cx);
        });
        // completion may populate a hidden conversation, never move the reader there.
        self.settle(id, cx);
    }
}
