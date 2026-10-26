//! Directory creation bypasses placement and project lookup entirely.
use super::{Page, Root};
use crate::directory_session::{DirectorySession, Submit};
use gpui::{AppContext as _, Context};

impl Root {
    /// A direct start uses this machine only; remote starts require an explicit choice.
    pub(super) fn start_general(&mut self, machine: Option<&str>, cx: &mut Context<Self>) {
        let server = self
            .machines
            .as_ref()
            .ok()
            .and_then(|machines| {
                machines
                    .iter()
                    .find(|m| machine.map_or(m.server.local, |name| m.server.machine == name))
            })
            .map(|m| m.server.clone());
        let Some(server) = server else {
            self.show_directory(cx);
            return;
        };
        self.start_setup(
            server.machine,
            server.client,
            super::starting::Plan::Plain(ev_client::Create {
                id: ev_client::new_input_id(),
                general: true,
                ..ev_client::Create::default()
            }),
            cx,
        );
    }

    pub(super) fn directory_places(&self) -> Vec<crate::project_manager::Place> {
        self.machines
            .as_ref()
            .map(|machines| {
                machines
                    .iter()
                    .filter(|m| m.stale.is_none() && m.sessions.is_ok())
                    .map(|m| crate::project_manager::Place {
                        machine: m.server.machine.clone(),
                        client: m.server.client.clone(),
                        local: m.server.local,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn refresh_directory_places(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.new_session {
            let places = self.directory_places();
            page.update(cx, |page, cx| page.refresh_places(places, cx));
        }
        if let Some(page) = &self.directory_session {
            let places = self.directory_places();
            page.update(cx, |page, cx| page.refresh_places(places, cx));
        }
    }

    pub(super) fn show_directory(&mut self, cx: &mut Context<Self>) {
        let places = self.directory_places();
        let page = match self
            .directory_session
            .clone()
            .filter(|page| page.read(cx).has_draft(cx))
        {
            Some(page) => {
                page.update(cx, |page, cx| page.refresh_places(places, cx));
                page
            }
            None => cx.new(|cx| DirectorySession::new(places, cx)),
        };
        page.update(cx, DirectorySession::focus_path);
        self.directory_session = Some(page.clone());
        let events = vec![
            cx.subscribe(&page, |root, _, submit: &Submit, cx| {
                root.start_setup(
                    submit.machine.clone(),
                    submit.client.clone(),
                    super::starting::Plan::Plain(submit.create.clone()),
                    cx,
                );
                if let Some(context) = &submit.context
                    && let Some(setup) = root.setups.last()
                {
                    setup.view.update(cx, |view, cx| {
                        view.editor
                            .update(cx, |editor, cx| editor.set_text(context, cx));
                    });
                }
            }),
            cx.subscribe(&page, |root, _, _: &crate::directory_session::Back, cx| {
                root.dismiss_page(cx);
            }),
            cx.subscribe(&page, |root, _, request: &super::ConnectRequest, cx| {
                root.connection_wanted = Some(request.0);
                cx.notify();
            }),
        ];
        self.show_page(Page::Directory(page), events, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn quick_general_uses_local_or_explicit_machine_and_never_auto_places() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(&mut cx, |root, cx| {
            let mut machines = super::super::fixture::listing(std::iter::empty());
            let mut remote = machines[0].clone();
            remote.server.machine = "remote".into();
            remote.server.local = false;
            machines.insert(0, remote);
            root.machines = Ok(machines);
            root.start_general(None, cx);
            root.start_general(Some("remote"), cx);
            assert_eq!(root.setups.len(), 2);
            assert_eq!(root.setups[0].title, "New General session on mac");
            assert_eq!(root.setups[1].title, "New General session on remote");
            assert_ne!(root.setups[0].id, root.setups[1].id);
            root.start_general(Some("missing"), cx);
            assert!(matches!(root.page, Some(Page::Directory(_))));
            assert_eq!(root.setups.len(), 2);
            root.machines.as_mut().unwrap().retain(|m| !m.server.local);
            root.start_general(None, cx);
            assert!(matches!(root.page, Some(Page::Directory(_))));
            assert_eq!(root.setups.len(), 2);
        });
    }

    #[test]
    fn directory_draft_survives_navigation_and_blocks_quit() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(&mut cx, |root, cx| {
            root.show_directory(cx);
            assert!(matches!(root.page, Some(Page::Directory(_))));
            let page = root.directory_session.clone().unwrap();
            page.update(cx, |page, cx| page.write_path("/remote/draft", cx));
            root.page = None;
            assert!(root.keep_drafts(cx));
            let Some(Page::Directory(restored)) = &root.page else {
                panic!("quit must reveal the draft")
            };
            assert_eq!(restored.entity_id(), page.entity_id());
            assert!(restored.read(cx).has_draft(cx));
            root.show_directory(cx);
            assert_eq!(
                root.directory_session.as_ref().unwrap().entity_id(),
                page.entity_id()
            );
        });
    }
}
