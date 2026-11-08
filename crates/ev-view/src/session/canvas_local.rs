//! Memory-only saved scenes, frozen into the existing first-input handoff.

use super::*;

#[derive(Clone)]
pub(crate) struct Transfer {
    pub save: CanvasSave,
    pub prepared: Arc<crate::images::Prepared>,
    pub attachment: Option<u64>,
    pub uploaded: bool,
    pub receipt: Option<CanvasScene>,
}

impl SessionView {
    pub(crate) fn initial_canvases(&self) -> Vec<Transfer> {
        self.canvases.local.clone()
    }

    pub(crate) fn bind_initial_canvases(&mut self, transfers: &[Transfer]) {
        for transfer in transfers {
            let Some(scene) = &transfer.receipt else {
                continue;
            };
            self.canvases.scenes.retain(|old| old.id != scene.id);
            self.canvases.scenes.push(scene.clone());
            self.canvases
                .local
                .retain(|local| local.save.scene.id != scene.id);
            if let Some(draft) = self
                .canvases
                .draft
                .as_mut()
                .filter(|draft| draft.id == scene.id)
            {
                draft.saved = Some(scene.clone());
            }
        }
    }

    pub(super) fn save_local_canvas(&mut self, cx: &mut Context<Self>) {
        if self.initial.as_ref().is_some_and(|state| state.pending) {
            self.canvas_failed("The first message is transferring the retained local revisions. Retry that transfer before saving again.".into(), cx);
            return;
        }
        let Some(draft) = &self.canvases.draft else {
            return;
        };
        let (id, name, width, height) = (
            draft.id.clone(),
            draft.name.clone(),
            draft.width,
            draft.height,
        );
        let marks = self.canvas_marks(cx);
        let shapes = self
            .canvases
            .editor
            .as_ref()
            .unwrap()
            .editor
            .read(cx)
            .shapes()
            .to_vec();
        let operation = ev_client::new_input_id();
        self.canvases.loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bytes = Source::blank(width, height).export(&shapes)?;
                    let prepared = Arc::new(crate::images::prepare(&bytes)?);
                    // this reference is local metadata only; transfer replaces it with the upload receipt.
                    let scene = CanvasScene {
                        schema: ev_protocol::CANVAS_SCHEMA,
                        id,
                        name: name.clone(),
                        width,
                        height,
                        revision: 1,
                        marks,
                        preview: ev_protocol::Attachment {
                            reference: "0".repeat(64),
                            name: format!("{name}.png"),
                            mime: "image/png".into(),
                            size: bytes.len() as u64,
                            width,
                            height,
                        },
                    };
                    scene.validate()?;
                    Ok::<_, String>(Transfer {
                        save: CanvasSave {
                            operation,
                            expected_revision: 0,
                            scene,
                        },
                        prepared,
                        attachment: None,
                        uploaded: false,
                        receipt: None,
                    })
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.canvases.loading = false;
                match result {
                    Ok(transfer) => {
                        let scene = transfer.save.scene.clone();
                        view.canvases
                            .local
                            .retain(|old| old.save.scene.id != scene.id);
                        view.canvases.local.push(transfer);
                        view.canvases.scenes.retain(|old| old.id != scene.id);
                        view.canvases.scenes.push(scene.clone());
                        if let Some(draft) = &mut view.canvases.draft {
                            draft.saved = Some(scene);
                        }
                        view.canvases.error = None;
                        if let Some(surface) = &view.canvases.editor {
                            surface.editor.update(cx, Editor::finish_saving);
                        }
                        if view.canvases.attach_after_save && !view.canvas_dirty(cx) {
                            view.attach_canvas_revision(cx);
                        }
                        view.canvases.attach_after_save = false;
                        if view.canvases.close_after_save && !view.canvas_dirty(cx) {
                            view.discard_canvas(cx);
                        }
                        view.canvases.close_after_save = false;
                    }
                    Err(error) => view.canvas_failed(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn attach_canvas_revision(&mut self, cx: &mut Context<Self>) {
        let Some(scene) = self
            .canvases
            .draft
            .as_ref()
            .and_then(|draft| draft.saved.clone())
        else {
            return;
        };
        if self.initial.is_some() {
            let Some(local) = self
                .canvases
                .local
                .iter_mut()
                .find(|local| local.save.scene.id == scene.id)
            else {
                return;
            };
            if local.attachment.is_some_and(|key| {
                self.attaching
                    .pending
                    .iter()
                    .any(|pending| pending.key == key && pending.preview_matches(&local.prepared))
            }) {
                return;
            }
            // the chip owns only a pin. Removing it never removes the editable scene.
            let key = self.attaching.add_canvas(
                scene.preview.name.clone(),
                local.prepared.clone(),
                Arc::new(local.prepared.bytes.clone()),
            );
            if let Some(pending) = self
                .attaching
                .pending
                .iter_mut()
                .find(|pending| pending.key == key)
            {
                pending.applied = true;
                pending.canvas = false;
            }
            local.attachment = Some(key);
        } else {
            self.attaching.restore(std::slice::from_ref(&scene.preview));
        }
        cx.notify();
    }
}
