//! Saved text belongs to the companion, not the editor or its save base.

use std::sync::Arc;

use ev_live::{FileContent, FileReadError, FileRequests, FileWatch};
use ev_ui::{Id, Ui};

use crate::app::Desk;
use crate::document::Phase;
use crate::md_preview::adopt::FileRevision;
use crate::md_preview_ops::Source;
use crate::panes::Resource;
use crate::views::Body;

#[derive(Default)]
pub(crate) struct DiskFollow {
    basis_version: Option<String>,
    basis_load: Option<(u64, u64)>,
    basis_eol: &'static str,
    observed_version: Option<String>,
    file: Option<Arc<FileContent>>,
    generation: u64,
    revision: u64,
    error: Option<FileReadError>,
    route: Option<ev_live::FolderRoute>,
    watch: Option<Watching>,
}

pub(crate) enum DiskPreview<'a> {
    Current(
        &'a Arc<FileContent>,
        FileRevision,
        Option<&'a ev_live::FolderRoute>,
    ),
    Retained,
}

struct Watching {
    watch: FileWatch,
    seen: u64,
    editor: Option<(u64, u64, u64)>,
    baseline: Option<String>,
}

#[derive(Clone, Copy)]
struct Basis<'a> {
    editor: Option<(u64, u64, u64)>,
    load: Option<(u64, u64)>,
    version: Option<&'a str>,
    saved: Option<&'a ev_edit::buffer::Snapshot>,
    saved_eol: &'static str,
}

impl DiskFollow {
    pub(crate) fn detached(version: Option<String>, eol: &'static str) -> Self {
        Self {
            basis_version: version,
            basis_eol: eol,
            ..Self::default()
        }
    }

    pub(crate) fn detach(
        &mut self,
        hub: &ev_live::Hub,
        load: (u64, u64),
        version: Option<String>,
        eol: &'static str,
    ) {
        self.ready_baseline(hub, Some(load), version);
        self.basis_load = None;
        self.basis_eol = eol;
    }

    pub(crate) fn stop(&mut self) {
        self.watch = None;
    }

    pub(crate) fn retire(&mut self, hub: &ev_live::Hub) {
        self.stop();
        self.route = None;
        self.observed_version = None;
        if let Some(old) = self.file.take() {
            hub.retire(ev_live::Retired::File(old));
        }
    }

    pub(crate) fn rebind(&mut self, hub: &ev_live::Hub) {
        self.retire(hub);
        self.generation = self.generation.wrapping_add(1);
        self.error = None;
    }

    fn has_base(&self, load: Option<(u64, u64)>, version: Option<&str>) -> bool {
        self.basis_load == load && self.basis_version.as_deref() == version
    }

    fn ready_baseline(
        &mut self,
        hub: &ev_live::Hub,
        load: Option<(u64, u64)>,
        version: Option<String>,
    ) {
        if !self.has_base(load, version.as_deref()) {
            // a confirmed editor load or save is newer than our prior base.
            // do not let a disk observation made against that base take over again.
            self.rebind(hub);
            self.basis_load = load;
            self.basis_version = version;
        }
    }

    pub(crate) fn pending(&self) -> bool {
        self.watch
            .as_ref()
            .is_some_and(|watch| watch.seen != watch.watch.slot().generation())
    }

    fn take(&mut self, hub: &ev_live::Hub) {
        if !self.pending() {
            return;
        }
        let watch = self.watch.as_mut().expect("a moved watch");
        let (state, seen) = watch.watch.slot().load_with_generation();
        watch.seen = seen;
        if !state.is_current() && state.error.is_none() {
            return;
        }
        self.error.clone_from(&state.error);
        if !state.is_current() {
            return;
        }
        if !self.route_current() {
            // an old connection's prepared rows cannot install on the new load
            self.generation = self.generation.wrapping_add(1);
        }
        self.route = state.route();
        if !state.version.is_empty() {
            self.observed_version = Some(state.version.clone());
        }
        if let Some(file) = &state.file
            && self
                .file
                .as_ref()
                .is_none_or(|before| before.version != file.version)
        {
            self.revision = self.revision.wrapping_add(1);
            if let Some(old) = self.file.replace(Arc::clone(file)) {
                hub.retire(ev_live::Retired::File(old));
            }
        }
    }
}

impl Desk {
    /// Stop hidden companions before adopting a reply, and restart against
    /// the latest acknowledged editor base. Old replies stay in old slots.
    pub(crate) fn sync_preview_disks(&mut self) {
        let hub = self.wiring.hub();
        for at in 0..self.views.list.len() {
            let view = &self.views.list[at];
            let Body::Preview(tab) = &view.body else {
                continue;
            };
            let disk = &tab.disk;
            let basis = match tab.source {
                Source::Editor(source) => self.views.file(source).and_then(editor_basis),
                Source::Saved(ref saved) => Some(Basis {
                    editor: None,
                    load: None,
                    version: disk.basis_version.as_deref(),
                    saved: saved.as_ref().map(|(snapshot, _)| snapshot),
                    saved_eol: disk.basis_eol,
                }),
            };
            let basis = basis.filter(|_| self.resource_visible(Resource::View(view.serial)));
            let replacement = basis.filter(|basis| disk.needs_watch(*basis)).map(|basis| {
                disk.start(
                    &hub.file_requests(),
                    &tab.session,
                    &tab.identity.path,
                    basis,
                )
            });
            let watching = basis.is_some();
            let load = basis.and_then(|basis| basis.load);
            let eol = basis.map_or("", |basis| basis.saved_eol);
            let Body::Preview(tab) = &mut self.views.list[at].body else {
                unreachable!()
            };
            let disk = &mut tab.disk;
            if !watching {
                disk.stop();
                continue;
            }
            if let Some(watch) = replacement {
                disk.ready_baseline(hub, load, watch.baseline.clone());
                disk.basis_eol = eol;
                disk.watch = Some(watch);
            }
            disk.take(hub);
        }
    }

    fn disk_basis(&self, serial: u64) -> Option<&DiskFollow> {
        let tab = self.views.companion(serial)?;
        let (load, baseline) = match tab.source {
            Source::Editor(source) => {
                let files = &self.views.file(source)?.host.editor().files;
                (Some((source, files.generation)), files.version.as_deref())
            }
            Source::Saved(_) => (None, tab.disk.basis_version.as_deref()),
        };
        tab.disk.has_base(load, baseline).then_some(&tab.disk)
    }

    pub(crate) fn preview_disk(&self, serial: u64) -> Option<DiskPreview<'_>> {
        let disk = self.disk_basis(serial)?;
        if disk.route_current() && disk.error.is_none() {
            let (file, revision) = disk.text(serial)?;
            return Some(DiskPreview::Current(file, revision, disk.route.as_ref()));
        }
        // a failed read must not replace the last painted rows with a pending build.
        let preview = self.views.preview(serial)?;
        if preview.shown_disk_revision(serial).is_some()
            || (disk.text(serial).is_some() && preview.shown().is_some())
        {
            Some(DiskPreview::Retained)
        } else {
            None
        }
    }

    /// The exact version a completed disk check observed.
    #[cfg(feature = "probe")]
    pub fn preview_file_checked_version(&self, serial: u64) -> Option<String> {
        let watch = &self.views.companion(serial)?.disk.watch.as_ref()?.watch;
        let version = watch.slot().load().version.clone();
        (!version.is_empty()).then_some(version)
    }

    #[cfg(feature = "probe")]
    pub fn preview_file_is_stale(&self, serial: u64) -> bool {
        self.views
            .companion(serial)
            .is_some_and(|tab| tab.disk.error.is_some() || !tab.disk.route_current())
    }

    pub(crate) fn preview_disk_status(&self, ui: &mut Ui, serial: u64) {
        let Some(tab) = self.views.companion(serial) else {
            return;
        };
        let dirty = matches!(tab.source, Source::Editor(source) if self.views.file(source).is_some_and(crate::file_tabs::FileTab::dirty));
        tab.disk
            .status(ui, self.preview_disk(serial).is_some(), dirty);
    }
}

fn editor_basis(tab: &crate::file_tabs::FileTab) -> Option<Basis<'_>> {
    let host = &tab.host;
    let files = &host.editor().files;
    (*host.phase() != Phase::Loading).then_some(Basis {
        editor: Some((tab.serial, host.newest_ticket(), files.generation)),
        load: Some((tab.serial, files.generation)),
        version: files.version.as_deref(),
        saved: host.saved_snapshot().map(|(snapshot, _, _)| snapshot),
        saved_eol: host.saved_eol(),
    })
}

impl DiskFollow {
    fn text(&self, serial: u64) -> Option<(&Arc<FileContent>, FileRevision)> {
        let file = self.file.as_ref()?;
        Some((
            file,
            FileRevision {
                editor: serial, // companion serials do not collide with editor serials
                generation: self.generation,
                number: self.revision,
            },
        ))
    }

    fn route_current(&self) -> bool {
        self.route
            .as_ref()
            .is_none_or(ev_live::FolderRoute::is_current)
    }

    pub(crate) fn status(&self, ui: &mut Ui, showing_disk: bool, dirty: bool) {
        use ev_live::FileReadError::{Failed, Missing, Unsupported, UpdateRequired};
        let words = match &self.error {
            Some(Missing(_)) => "File missing; preview is not current.",
            Some(UpdateRequired) => "Update the server to follow file changes.",
            Some(Failed(_)) => "Could not check the file; preview is not current.",
            None if !self.route_current() => "File connection changed; checking for updates.",
            Some(Unsupported { .. }) => "File is not supported text; preview is not current.",
            None if showing_disk && dirty => "Showing saved file; editor draft kept.",
            None => return,
        };
        let caption = ui.theme().caption;
        ui.label(Id::new("disk-status"), words, &caption, true);
    }

    fn needs_watch(&self, basis: Basis<'_>) -> bool {
        self.watch.as_ref().is_none_or(|watch| {
            watch.editor != basis.editor || watch.baseline.as_deref() != basis.version
        })
    }

    fn start(
        &self,
        requests: &FileRequests,
        session: &ev_live::SessionKey,
        path: &str,
        basis: Basis<'_>,
    ) -> Watching {
        // after a failure, require a full read so a new watch also reports recovery
        let version = if !self.has_base(basis.load, basis.version) {
            basis.version
        } else if self.error.is_some() || !self.route_current() {
            None
        } else {
            self.observed_version
                .as_deref()
                .or_else(|| self.file.as_ref().map(|file| file.version.as_str()))
                .or(basis.version)
        };
        let previous = self
            .has_base(basis.load, basis.version)
            .then(|| self.file.clone())
            .flatten();
        let baseline = if let Some(file) = previous {
            Some(ev_live::FileBaseline {
                bytes: Some(file.content.len()),
                matches: Arc::new(move |text| file.content == text),
            })
        } else if let Some(saved) = basis.saved.cloned() {
            let eol = basis.saved_eol;
            Some(ev_live::FileBaseline {
                bytes: Some(saved.len() + eol.len()),
                matches: Arc::new(move |text| same_snapshot(&saved, eol, text)),
            })
        } else {
            Some(ev_live::FileBaseline {
                bytes: None,
                matches: Arc::new(|_| false),
            })
        };
        let watch = requests.watch_file_with_baseline(
            session.clone(),
            path.to_owned(),
            version.unwrap_or_default().to_owned(),
            self.route.clone(),
            baseline,
        );
        Watching {
            watch,
            seen: 0,
            editor: basis.editor,
            baseline: basis.version.map(str::to_owned),
        }
    }
}

/// Compares the confirmed rope snapshot without copying it on the UI thread.
fn same_snapshot(snapshot: &ev_edit::buffer::Snapshot, eol: &str, text: &str) -> bool {
    let Some(body) = text.strip_suffix(eol) else {
        return false;
    };
    let bytes = body.as_bytes();
    if snapshot.len() != bytes.len() {
        return false;
    }
    let mut at = 0;
    while at < bytes.len() {
        let chunk = snapshot.bytes_from(at);
        if chunk.is_empty() || !bytes[at..].starts_with(chunk) {
            return false;
        }
        at += chunk.len();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::same_snapshot;
    use ev_edit::buffer::Snapshot;

    #[test]
    fn confirmed_snapshot_comparison_includes_the_exact_final_line_ending() {
        let body = "éabc".repeat(4096);
        let snapshot = Snapshot::from_text(&body);
        for eol in ["", "\n", "\r\n"] {
            assert!(same_snapshot(&snapshot, eol, &format!("{body}{eol}")));
            assert!(!same_snapshot(&snapshot, eol, &format!("{body}x{eol}")));
        }
        assert!(!same_snapshot(&snapshot, "\r\n", &format!("{body}\n")));
    }
}
