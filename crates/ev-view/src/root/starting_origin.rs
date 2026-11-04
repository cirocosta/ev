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
            self.submit_origin(id, cx);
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
                    root.submit_origin(&id, cx);
                }
            });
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
            view.bind_empty(
                &key.1,
                client,
                self.clients.clone(),
                &origin.images,
                &origin.uploaded,
                cx,
            );
        });
        // completion may populate a hidden conversation, never move the reader there.
        self.settle(id, cx);
    }
}
