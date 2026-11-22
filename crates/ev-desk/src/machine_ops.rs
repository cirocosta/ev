//! The machine page in the window: it opens in place of the session
//! area, watches the machine's memory while it shows, and closes with
//! "Back to app" or when another page takes the window.

use std::sync::Arc;

use ev_live::MemoryScope;
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::machine::{
    self, MachinePage,
    pairing::{Lookup, Panel},
};
use crate::memory_ops::Owner;

impl Desk {
    /// Opens the page of `machine` in place of the session area. Another
    /// machine's page is replaced; the Archives page closes.
    pub fn open_machine_page(&mut self, machine: &str) {
        if self
            .machine_page
            .as_ref()
            .is_some_and(|p| *p.machine == *machine)
        {
            return;
        }
        self.close_archives();
        self.close_project_page();
        self.set_settings_open(false);
        self.machine_page = Some(MachinePage::new(machine));
        self.again = true;
    }

    /// Closes the machine page: its watch ends.
    pub fn close_machine_page(&mut self) {
        if self.machine_page.take().is_some() {
            self.again = true;
        }
    }

    /// The machine whose page shows.
    pub fn machine_page(&self) -> Option<&str> {
        self.machine_page.as_ref().map(|p| &*p.machine)
    }

    /// Keeps the page's memory up to date while it shows; another page
    /// that took the window closes it.
    pub(crate) fn sync_machine_page(&mut self) {
        if self.machine_page.is_none() {
            return;
        }
        if self.settings_open || self.start.is_some() || self.archives.is_some() {
            self.close_machine_page();
            return;
        }
        let hub = self.wiring.hub();
        let mut notices = Vec::new();
        if let Some(page) = self.machine_page.as_mut() {
            let scope = MemoryScope::Machine(Arc::clone(&page.machine));
            page.memory.show_scope(hub, &scope);
            page.memory.sync();
            // the poll runs while the page shows, and ends with it
            let watch = page
                .watch
                .get_or_insert_with(|| hub.watch_machine(&page.machine));
            let slot = watch.slot();
            if slot.generation() != page.taken {
                let (health, generation) = slot.load_with_generation();
                page.health = health;
                page.taken = generation;
            }
            if page
                .refreshing
                .is_some_and(|ticket| page.health.refreshed >= ticket)
            {
                page.refreshing = None;
                page.memory_check = page
                    .health
                    .memory_connection
                    .as_ref()
                    .and_then(|answer| answer.as_ref().ok())
                    .cloned();
            }
            if let Some(next) = page.memory_check.as_ref()
                && let Some(bound) = page
                    .memory
                    .watch()
                    .and_then(ev_live::MemoryListWatch::connection)
            {
                match bound {
                    Ok(old) if old.same_route(next) => {
                        if let Some(watch) = page.memory.watch() {
                            watch.refresh();
                        }
                    }
                    _ => page.memory.rebind(hub, &scope, Arc::clone(next)),
                }
                page.memory_check = None;
            }
            notices = page.memory.take_answers();
        }
        for notice in notices {
            self.notify_at(crate::app::NoticeHost::Window, notice);
        }
    }

    /// Whether the page's memory has rows it has not shown.
    pub(crate) fn machine_page_wants_frame(&self) -> bool {
        self.machine_page.as_ref().is_some_and(|p| {
            p.memory.stale()
                || p.pairing
                    .as_ref()
                    .is_some_and(|lookup| lookup.slot.generation() != lookup.generation)
                || p.watch
                    .as_ref()
                    .is_some_and(|w| w.slot().generation() != p.taken)
        })
    }

    /// Whether the machine page polls its machine: a test waits on it.
    pub fn machine_page_polls(&self) -> u64 {
        self.machine_page.as_ref().map_or(0, |p| p.health.polls)
    }

    /// The page's published report, for deterministic test barriers.
    #[cfg(feature = "probe")]
    pub fn machine_page_slot(&self) -> Option<ev_live::Slot<ev_live::MachineHealth>> {
        self.machine_page
            .as_ref()?
            .watch
            .as_ref()
            .map(|watch| watch.slot().clone())
    }

    /// Triggers a periodic health sample for chart fixtures and measurements.
    pub fn poll_machine_page(&self) {
        if let Some(watch) = self
            .machine_page
            .as_ref()
            .and_then(|page| page.watch.as_ref())
        {
            watch.poll();
        }
    }

    /// Asks the machine page's server again now.
    pub fn refresh_machine_page(&mut self) {
        if let Some(page) = self.machine_page.as_mut()
            && let Some(watch) = &page.watch
        {
            page.refreshing = Some(watch.refresh());
            self.again = true;
        }
    }

    /// Whether a requested check still waits: the showcase waits for a
    /// refused check to finish before capturing its error.
    #[cfg(target_os = "macos")]
    pub(crate) fn machine_page_refreshing(&self) -> bool {
        self.machine_page.as_ref().is_some_and(|page| {
            page.refreshing
                .is_some_and(|ticket| page.health.refreshed < ticket)
        })
    }

    /// The quads each chart of the machine page was last drawn with:
    /// load, memory, disk, sessions.
    pub fn machine_chart_quads(&self) -> [usize; 4] {
        let mut out = [0; 4];
        if let Some(page) = &self.machine_page {
            for (n, view) in out.iter_mut().zip(&page.charts) {
                *n = view.line.quads();
            }
        }
        out
    }

    /// Draws the charts of the machine page's host rows over their nodes,
    /// clipped to the page's scroll. A chart lays its quads again only
    /// for a new sample, a new box or a new scale.
    pub(crate) fn paint_machine_charts(&mut self, cx: &mut ev_ui::PaintCx) {
        use ev_draw::geom::{Point, Size};
        let Some(page) = self.machine_page.as_mut() else {
            return;
        };
        let health = Arc::clone(&page.health);
        let clip = page.clip.and_then(|id| cx.rect(id));
        if let (Some(slot), Some(rect), Some(clip)) = (
            &page.pairing,
            page.pairing_node.and_then(|id| cx.rect(id)),
            clip,
        ) {
            slot.shown.paint(cx, rect, clip);
        }
        let scale = cx.scale().0;
        let charts = [&health.load, &health.memory, &health.disk, &health.sessions];
        let mut slot = None;
        for (chart, view) in charts.into_iter().zip(&mut page.charts) {
            let Some(rect) = view.node.and_then(|id| cx.rect(id)) else {
                continue;
            };
            let size = Size::new(rect.w, rect.h);
            view.line
                .update((chart.rev, &chart.points), size, machine::STROKE, scale);
            let slot = *slot.get_or_insert_with(|| {
                let at = ev_draw::frame::Slot::new(Point::default(), clip.unwrap_or_default(), 1.0);
                cx.frame().slot(at)
            });
            let ink = ev_draw::color::Paint::indexed(crate::theme::role::TEXT_2);
            view.line.paint(cx.frame(), slot, (rect.x, rect.y), ink);
        }
    }

    /// Declares the page in the main column.
    pub(crate) fn declare_machine_page(&mut self, ui: &mut Ui) {
        let width = self.page_width(ui);
        let Some(page) = self.machine_page.as_mut() else {
            return;
        };
        if let Some(lookup) = &mut page.pairing
            && lookup.slot.generation() != lookup.generation
        {
            (lookup.shown, lookup.generation) = lookup.slot.load_with_generation();
        }
        if let Some(lookup) = &mut page.pairing {
            if !lookup.visible && !lookup.shown.is_loading() {
                page.pairing = None;
            } else if let Some(until) = lookup.reveal_until {
                if ui.now() >= until {
                    lookup.reveal_until = None;
                } else {
                    ui.request_frame_at(until);
                }
            }
        }
        let mut out = machine::declare(ui, &self.styles, &mut self.marks, page, width);
        // the strip was declared with the last frame's answer
        if out.scrolled != page.scrolled {
            page.scrolled = out.scrolled;
            self.again = true;
        }
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, usize::MAX, area));
        }
        page.clip = out.clip;
        if out.refresh {
            if let Some(watch) = &page.watch {
                page.refreshing = Some(watch.refresh());
            }
            self.again = true;
        }
        if out.reveal_pairing
            && let Some(lookup) = &mut page.pairing
        {
            lookup.reveal_until = Some(ui.now() + std::time::Duration::from_secs(30));
            self.again = true;
        }
        if out.toggle_pairing {
            if let Some(lookup) = &mut page.pairing {
                lookup.visible = !lookup.visible;
                lookup.reveal_until = None;
                page.pairing_node = None;
                if !lookup.visible && !lookup.shown.is_loading() {
                    page.pairing = None;
                }
            } else {
                let slot = self.wiring.slot(Panel::Loading);
                slot.watch(true);
                let cancel = tokio_util::sync::CancellationToken::new();
                let (shown, generation) = slot.load_with_generation();
                page.pairing = Some(Lookup {
                    slot: slot.clone(),
                    shown,
                    generation,
                    visible: true,
                    reveal_until: None,
                    _cancel: cancel.clone().drop_guard(),
                });
                let hub = self.wiring.hub();
                let pairing = hub.phone_pairing(Arc::clone(&page.machine));
                hub.spawn_owned(move |root| async move {
                    let Some(Some(answer)) = root
                        .run_until_cancelled(cancel.run_until_cancelled(pairing))
                        .await
                    else {
                        return;
                    };
                    let panel = match answer {
                        Ok(Some(target)) => Panel::for_target(target),
                        Ok(None) => {
                            Panel::Unavailable("This machine has no network address for a phone.")
                        }
                        Err(_) => {
                            Panel::Unavailable("Could not get a phone address from this server.")
                        }
                    };
                    slot.publish(Arc::new(panel));
                });
            }
            self.again = true;
        }
        let owner = Owner::Machine(Arc::clone(&page.machine));
        if let Some(send) = out.memory.take() {
            self.memory_send(&owner, send);
        }
        if out.back {
            self.close_machine_page();
        }
    }
}
