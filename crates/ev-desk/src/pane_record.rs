//! The native workbench envelope is provenance; Arrangement owns live placement.

use crate::app::Desk;
use crate::panes::Resource;
use crate::persist::record_key;
use crate::record::workbench::{Column, Tab, ViewReference, Workbench};
use crate::views::Body;
use ev_live::SessionKey;

impl Desk {
    fn resource_record(&self, resource: Resource) -> Option<Tab> {
        match resource {
            // Home and Settings open fresh; their tabs are not restored
            Resource::Page(_) => None,
            Resource::Session(serial) => self
                .tabs
                .find_serial(serial)
                .and_then(|at| self.tabs.get(at))
                .map(|tab| Tab::Session(record_key(&tab.key))),
            Resource::View(serial) => {
                let view = self.views.get(serial)?;
                let extra = std::collections::BTreeMap::new();
                Some(match &view.body {
                    Body::File(tab) => Tab::FileReference {
                        file: tab.as_ref().into(),
                        extra,
                    },
                    Body::Terminal(tab) => Tab::Terminal {
                        owner: record_key(&view.owner),
                        id: tab.id().to_string(),
                    },
                    Body::Review(review) => Tab::ViewReference {
                        view: ViewReference::Review {
                            machine: review.machine.to_string(),
                            root: review.root.clone(),
                            workspace: review.workspace().map(str::to_owned),
                            commit: review.commit.clone(),
                            worktree: review.worktree,
                            pull: review.pull_target(),
                            extra: extra.clone(),
                        },
                        extra,
                    },
                    Body::Details => Tab::ViewReference {
                        view: ViewReference::Details {
                            session: record_key(&view.owner),
                            extra: extra.clone(),
                        },
                        extra,
                    },
                    Body::Timeline(_) => Tab::ViewReference {
                        view: ViewReference::Timeline {
                            session: record_key(&view.owner),
                            extra: extra.clone(),
                        },
                        extra,
                    },
                    Body::Files(files) => Tab::ViewReference {
                        view: ViewReference::Files {
                            machine: files.machine.to_string(),
                            root: files.root.to_string(),
                            session: Some(record_key(&files.session)),
                            extra: extra.clone(),
                        },
                        extra,
                    },
                    Body::Prompt(_) | Body::Browser(_) | Body::Preview(_) => return None,
                })
            }
        }
    }

    pub(crate) fn claim_resource(&self, resource: Resource) {
        if let Some(persist) = &self.persist
            && let Some(tab) = self.resource_record(resource)
        {
            persist.claim(tab);
        }
    }

    pub(crate) fn saved_arrangement(&self) -> Workbench {
        let mut columns = Vec::new();
        let mut focused = None;
        for pane in self.panes.panes() {
            let tabs: Vec<_> = pane
                .tabs()
                .iter()
                .filter_map(|resource| self.resource_record(*resource))
                .collect();
            let selected = pane.selected().and_then(|selected| {
                if self.resource_record(selected).is_some() {
                    return Some(selected);
                }
                pane.tabs()
                    .iter()
                    .skip_while(|resource| **resource != selected)
                    .skip(1)
                    .copied()
                    .find(|resource| self.resource_record(*resource).is_some())
                    .or_else(|| {
                        self.resource_owner(selected)
                            .and_then(|owner| self.tabs.find(owner))
                            .and_then(|at| self.tabs.get(at))
                            .map(|tab| Resource::Session(tab.serial))
                    })
            });
            let active = selected
                .filter(|resource| pane.tabs().contains(resource))
                .and_then(|resource| self.resource_record(resource))
                .or_else(|| tabs.first().cloned());
            if pane.id() == self.panes.command() {
                focused = selected
                    .and_then(|resource| self.resource_record(resource))
                    .or_else(|| active.clone());
            }
            columns.push(Column {
                id: pane.id().serial(),
                tabs,
                active,
                width: pane.width(),
                extra: std::collections::BTreeMap::default(),
            });
        }
        // Restore a detached session as a regular tab on the next launch.
        // Native window locations are not part of the workbench record.
        #[cfg(target_os = "macos")]
        if let Some((home, resource)) = self.satellite_tab
            && let Some(tab) = self.resource_record(resource)
        {
            let target = columns
                .iter()
                .position(|column| column.id == home.serial())
                .or_else(|| {
                    columns
                        .iter()
                        .position(|column| column.id == self.panes.command().serial())
                });
            if let Some(column) = target.and_then(|at| columns.get_mut(at)) {
                if !column.tabs.iter().any(|placed| placed.same_resource(&tab)) {
                    column.tabs.push(tab.clone());
                }
                if column.active.is_none() {
                    column.active = Some(tab.clone());
                }
                if focused.is_none() {
                    focused = Some(tab);
                }
            }
        }
        // a shell awaiting its accepted server close remains restorable.
        for (owner, id) in self.views.term_ids() {
            let terminal = Tab::Terminal {
                owner: record_key(owner),
                id: id.to_string(),
            };
            if columns
                .iter()
                .any(|column| column.tabs.iter().any(|tab| tab.same_resource(&terminal)))
            {
                continue;
            }
            let target = self
                .tabs
                .find(owner)
                .and_then(|at| self.tabs.get(at))
                .and_then(|tab| self.panes.placement(Resource::Session(tab.serial)))
                .map(crate::panes::PaneId::serial);
            let at = columns
                .iter()
                .position(|column| Some(column.id) == target)
                .unwrap_or(0);
            if let Some(column) = columns.get_mut(at) {
                column.tabs.push(terminal);
            }
        }
        let mut bench = Workbench {
            columns,
            focused,
            next_id: self.panes.next_serial(),
            ..Workbench::default()
        };
        bench.stamp_topology(Some(self.panes.tree().clone()));
        bench
    }

    fn resolve_record(&self, record: &Tab) -> Option<Resource> {
        let mut matches = self
            .tabs
            .iter()
            .map(|tab| Resource::Session(tab.serial))
            .chain(self.views.iter().map(|view| Resource::View(view.serial)))
            .filter(|resource| {
                self.resource_record(*resource)
                    .is_some_and(|one| one.same_resource(record))
            });
        let resource = matches.next()?;
        matches.next().is_none().then_some(resource)
    }

    #[allow(clippy::too_many_lines)] // restore materialized views before placing all resources
    pub(crate) fn restore_arrangement(&mut self) {
        let bench = std::mem::take(&mut self.restored.workbench);
        if bench.columns.is_empty() {
            return;
        }
        // owner facts may be needed even when no conversation tab was persisted.
        for record in bench.columns.iter().flat_map(|column| &column.tabs) {
            if self.resolve_record(record).is_some() {
                continue;
            }
            if let Tab::ViewReference {
                view:
                    ViewReference::Review {
                        machine,
                        root,
                        workspace,
                        commit,
                        worktree,
                        pull,
                        ..
                    },
                ..
            } = record
            {
                let owner = SessionKey::new(machine, "");
                let mut review = crate::review::Review::new(
                    &self.cx,
                    machine.as_str().into(),
                    root.clone(),
                    commit.clone(),
                );
                if let Some(target) = pull {
                    review.restore_pull(target.clone());
                } else if let Some(side) = worktree.filter(|_| commit.is_none()) {
                    review.set_worktree(side);
                }
                if let Some(workspace) = workspace.as_ref().filter(|_| pull.is_none()) {
                    review.restore_workspace(workspace.as_str());
                }
                self.add_view(&owner, Body::Review(Box::new(review)));
                continue;
            }
            let (owner, timeline) = match record {
                Tab::ViewReference {
                    view: ViewReference::Details { session, .. },
                    ..
                } => (session, false),
                Tab::ViewReference {
                    view: ViewReference::Timeline { session, .. },
                    ..
                } => (session, true),
                _ => continue,
            };
            let owner = SessionKey::new(&owner.0, &owner.1);
            self.ensure_tab(&owner);
            let body = if timeline {
                self.new_timeline(&owner)
            } else {
                Body::Details
            };
            self.push_view(&owner, body);
        }
        let records = || bench.columns.iter().flat_map(|column| &column.tabs);
        let resolve_placement = |desk: &Self, record: &Tab| {
            let resource = desk.resolve_record(record)?;
            // a legacy alias must not take the exact record's pane or claim
            if record.route_session().is_none()
                && let Some(live) = desk.resource_record(resource)
                && let Some(session) = live.route_session()
                && records().any(|exact| {
                    exact.route_session() == Some(session) && exact.same_resource(&live)
                })
            {
                return None;
            }
            Some(resource)
        };
        let focused = bench
            .focused
            .as_ref()
            .and_then(|record| resolve_placement(self, record));
        let columns = bench
            .columns
            .iter()
            .map(|column| {
                (
                    column.id,
                    column
                        .tabs
                        .iter()
                        .filter_map(|record| resolve_placement(self, record))
                        .collect(),
                    column
                        .active
                        .as_ref()
                        .and_then(|record| resolve_placement(self, record)),
                    column.width,
                )
            })
            .collect();
        let remaining: Vec<_> = self
            .panes
            .panes()
            .iter()
            .flat_map(|pane| pane.tabs().iter().copied())
            .collect();
        let restored = self.panes.restore(
            columns,
            focused,
            bench.columns.iter().map(|column| column.id).collect(),
        );
        if let Some(tree) = bench.topology() {
            self.panes.restore_tree(tree, &restored);
        }
        let target = self.panes.command();
        for resource in remaining {
            if self.panes.placement(resource).is_some() {
                continue;
            }
            let owner_pane = self
                .resource_owner(resource)
                .and_then(|owner| self.tabs.find(owner))
                .and_then(|at| self.tabs.get(at))
                .and_then(|tab| self.panes.placement(Resource::Session(tab.serial)))
                .unwrap_or(target);
            match resource {
                Resource::View(serial) => self.register_view_in(owner_pane, serial),
                Resource::Session(_) | Resource::Page(_) => {
                    self.panes.insert_after(owner_pane, resource, None);
                }
            }
        }
        if let Some(persist) = &self.persist {
            for record in records().filter(|record| resolve_placement(self, record).is_some()) {
                persist.claim(record.clone());
            }
        }
        self.derive_selection();
        if !self.covered() {
            self.restore_selected_focus();
        }
        self.tabs_changed();
    }
}
