use super::{Settings, store};
use crate::{editor::Editor, theme};
use ev_gui::{App, Context, Entity, Focusable, Subscription, Window, div, prelude::*, px};

pub(super) struct WorkerRow {
    pub(super) fields: [Entity<Editor>; 4],
    pub(super) remove: ev_gui::FocusHandle,
    _observed: [Subscription; 4],
}

impl Settings {
    pub(super) fn worker_form(&self, cx: &App) -> Vec<store::SSHWorker> {
        self.workers
            .iter()
            .map(|row| store::SSHWorker {
                name: row.fields[0].read(cx).text().to_string(),
                host: row.fields[1].read(cx).text().to_string(),
                config: row.fields[2].read(cx).text().to_string(),
                socket: row.fields[3].read(cx).text().to_string(),
            })
            .collect()
    }
    fn push_worker(&mut self, worker: &store::SSHWorker, cx: &mut Context<Self>) {
        let fields: [Entity<Editor>; 4] = std::array::from_fn(|i| {
            let values = [&worker.name, &worker.host, &worker.config, &worker.socket];
            cx.new(|cx| {
                let mut e = Editor::new("", cx).single_line();
                e.set_text(values[i], cx);
                e
            })
        });
        self.workers.push(WorkerRow {
            _observed: fields
                .each_ref()
                .map(|field| cx.observe(field, |_, _, cx| cx.notify())),
            fields,
            remove: cx.focus_handle(),
        });
    }
    pub(super) fn reset_workers(&mut self, form: &store::Form, cx: &mut Context<Self>) {
        self.workers.clear();
        self.ssh_invalid.clone_from(&form.ssh_invalid);
        for worker in &form.ssh_workers {
            self.push_worker(worker, cx);
        }
    }
    fn change_worker(
        &mut self,
        remove: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.editable() {
            return;
        }
        self.ssh_invalid = None;
        if let Some(index) = remove {
            self.workers.remove(index);
            window.focus(&self.worker_add);
        } else if self.workers.len() < 32 {
            self.push_worker(&store::SSHWorker::default(), cx);
            if let Some(row) = self.workers.last() {
                window.focus(&row.fields[0].focus_handle(cx));
            }
        }
        self.sync_workers(cx);
        cx.notify();
    }
    pub(super) fn activate_worker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.workers_toggle.is_focused(window) {
            if self.editable() {
                self.workers_open = !self.workers_open;
                self.sync_workers(cx);
                cx.notify();
            }
            return true;
        }
        if !self.workers_open {
            return false;
        }
        if self.worker_add.is_focused(window) {
            self.change_worker(None, window, cx);
            return true;
        }
        if let Some(index) = self
            .workers
            .iter()
            .position(|row| row.remove.is_focused(window))
        {
            self.change_worker(Some(index), window, cx);
            return true;
        }
        false
    }
    pub(super) fn workers_section(&self, cx: &mut Context<Self>) -> ev_gui::Div {
        let enabled = self.editable();
        let mut section = div()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(20.))
            .rounded_lg()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .child(
                div()
                    .id("toggle-ssh-workers")
                    .track_focus(&self.workers_toggle)
                    .cursor_pointer()
                    .rounded_md()
                    .focus(|s| s.bg(theme::hover()))
                    .child(if self.workers_open {
                        "SSH workers ▾"
                    } else {
                        "SSH workers ▸"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.workers_toggle);
                        this.activate_worker(window, cx);
                    })),
            );
        if !self.workers_open {
            return section;
        }
        section = section.child(
            div()
                .text_size(px(12.))
                .text_color(theme::muted())
                .child("Ev must already run remotely. Saved changes reload on this machine only."),
        );
        if let Some(error) = &self.ssh_invalid {
            section = section.child(error.clone());
        }
        for (index, worker) in self.workers.iter().enumerate() {
            let mut row = div().flex().flex_col().gap_2();
            for (i, label) in [
                "Name (target ssh:NAME)",
                "SSH alias",
                "SSH config (optional absolute path)",
                "Remote Ev socket (absolute path)",
            ]
            .iter()
            .enumerate()
            {
                row = row.child(
                    div().flex().flex_col().gap_1().child(*label).child(
                        div()
                            .p_2()
                            .rounded_md()
                            .bg(theme::panel())
                            .child(worker.fields[i].clone()),
                    ),
                );
            }
            row = row.child(
                div()
                    .id(("remove-worker", index))
                    .track_focus(&worker.remove)
                    .cursor_pointer()
                    .p_2()
                    .focus(|s| s.bg(theme::hover()))
                    .child("Remove worker")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if enabled {
                            this.change_worker(Some(index), window, cx);
                        }
                    })),
            );
            section = section.child(row);
        }
        section.child(
            div()
                .id("add-ssh-worker")
                .track_focus(&self.worker_add)
                .cursor_pointer()
                .p_2()
                .text_size(px(13.))
                .focus(|s| s.bg(theme::hover()))
                .child(if self.ssh_invalid.is_some() {
                    "Replace invalid SSH workers"
                } else {
                    "Add SSH worker"
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if enabled {
                        this.change_worker(None, window, cx);
                    }
                })),
        )
    }
}
