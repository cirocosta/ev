//! A Desk window backed by the local filesystem. Its key scopes the existing
//! file widgets and their requests; it never identifies a server session.

use std::path::Path;
use std::sync::Arc;

use ev_live::SessionKey;

#[cfg(any(target_os = "macos", test))]
mod files;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac_file;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Directory,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Open {
    pub path: String,
    pub kind: Kind,
    pub new_window: bool,
}

impl Open {
    pub(crate) fn valid_path(&self) -> bool {
        let path = Path::new(&self.path);
        !self.new_window
            && path.is_absolute()
            && !self.path.contains('\0')
            && path.components().all(|part| {
                matches!(
                    part,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
            && (self.kind == Kind::Directory || path.file_name().is_some())
    }

    pub fn title(&self) -> &str {
        Path::new(&self.path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&self.path)
    }

    fn root(&self) -> &str {
        match self.kind {
            Kind::File => Path::new(&self.path)
                .parent()
                .and_then(Path::to_str)
                .expect("absolute UTF-8 file path"),
            Kind::Directory => &self.path,
        }
    }
}

pub(crate) struct Workspace {
    pub(crate) target: Open,
    pub(crate) root: Arc<str>,
    pub(crate) key: SessionKey,
    pub(crate) explorer: crate::chrome::files::Presentation,
    pub(crate) close: Option<u64>,
    pub(crate) close_ready: bool,
}

impl Workspace {
    fn new(target: Open) -> Self {
        let key = SessionKey::new("local-files", target.root());
        Self {
            root: Arc::from(target.root()),
            target,
            key,
            explorer: crate::chrome::files::Presentation::default(),
            close: None,
            close_ready: false,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn setup(target: &Open) -> crate::app::Setup {
    let mut setup = crate::app::Setup::new(Arc::new(files::Files));
    setup.launch = crate::cli::Launch::Editor(target.clone());
    setup
}

impl crate::app::Desk {
    pub(crate) fn open_local_workspace(&mut self, target: Open) {
        let file = (target.kind == Kind::File).then(|| target.path.clone());
        self.sidebar_open = target.kind == Kind::Directory;
        self.local = Some(Workspace::new(target));
        if let Some(file) = file {
            self.open_local_file(&file);
        }
    }

    pub(crate) fn open_local_file(&mut self, file: &str) {
        let local = self.local.as_ref().expect("local workspace");
        let key = local.key.clone();
        let root = Arc::clone(&local.root);
        let path = Path::new(file)
            .strip_prefix(root.as_ref())
            .ok()
            .and_then(Path::to_str);
        if let Some(path) = path {
            if self.palette.is_some() {
                self.close_palette();
                self.palette_return = None;
            }
            self.open_workspace_file_in(&key, &root, path, 0);
        }
    }

    pub(crate) fn handoff_local(&mut self, target: Open) {
        if target.kind == Kind::File {
            let found = self
                .views
                .file_iter()
                .find(|tab| tab.identity.matches_absolute_path(&target.path))
                .map(|tab| {
                    (
                        tab.session().clone(),
                        Arc::clone(&tab.identity.root),
                        tab.identity.path.clone(),
                    )
                });
            if let Some((key, root, path)) = found {
                self.open_workspace_file_in(&key, &root, &path, 0);
                return;
            }
            if self
                .local
                .as_ref()
                .is_some_and(|local| Path::new(&target.path).starts_with(local.root.as_ref()))
            {
                self.open_local_file(&target.path);
                return;
            }
        }
        self.open_local_workspace(target);
    }

    pub(crate) fn begin_local_close(&mut self) {
        if self
            .local
            .as_ref()
            .is_some_and(|local| local.close.is_none())
        {
            self.next_local_close();
        }
    }

    fn next_local_close(&mut self) {
        let blocker = self.views.first_blocking_file();
        let local = self.local.as_mut().expect("local workspace");
        local.close = blocker;
        local.close_ready = blocker.is_none();
        if let Some(serial) = blocker {
            self.close_file(serial);
        } else {
            self.local_quit = true;
        }
        self.again = true;
    }

    pub(crate) fn settle_local_close(&mut self) {
        let Some(serial) = self.local.as_ref().and_then(|local| local.close) else {
            return;
        };
        if let Some(tab) = self.views.file(serial) {
            if !tab.host.saving() && tab.host.editor().dialog().is_none() {
                self.local.as_mut().expect("local workspace").close = None;
            }
        } else {
            self.next_local_close();
        }
    }
}

impl crate::app::Desk {
    pub(crate) fn local_explorer(&mut self, ui: &mut ev_ui::Ui) {
        use ev_ui::{Id, Sizing, Style};

        let local = self.local.as_mut().expect("local workspace");
        let key = local.key.clone();
        let root = Arc::clone(&local.root);
        let tree = self.files.entry(key.clone()).or_default();
        let column = Style::column()
            .size(Sizing::Fixed(self.sidebar_width), Sizing::GROW)
            .fill(ui.theme().surface);
        let mut result = None;
        ui.container(Id::new("local-explorer"), &column, |ui| {
            result = Some(crate::chrome::files::view(
                ui,
                &self.styles,
                &mut self.marks,
                tree,
                &mut local.explorer,
                &mut self.float_marks,
                local.target.title(),
                false,
                false,
            ));
        });
        if let Some((mut out, refresh)) = result {
            crate::icons::clip_view_marks(&mut self.mark_clips, self.marks.len(), out.marks);
            self.files_out(self.panes.command(), &key, &mut out, refresh, &root);
        }
    }
}

#[cfg(test)]
mod tests;
