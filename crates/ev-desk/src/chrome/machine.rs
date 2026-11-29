//! The machine page: what one ev server is doing, as a full-window page
//! (`144c5067:crates/ev-view/src/machine.rs`), on the page shell
//! ([`super::page_shell`]): the machine's name as the page's title, its
//! system and uptime under it, Refresh and "Back to app" on its row, and
//! a failed poll's error under them while the last report stays; the
//! host's rows
//! with their charts and the server build; and its memory, the panel of
//! the session's Details in the machine's scope. Providers, activity,
//! projects, running commands and sessions are not built yet.
//!
//! The host's rows are a calm definition list: the label in the `label`
//! role and `text_3` on a column 96 wide, the value in `ui` and the text
//! ink, and the metric's last 2 minutes as a line 120 by 28 at the row's
//! right (1.5 thick, `text_2`, no fill, no axes), drawn in the window's
//! paint from the quads [`ev_ui::polyline::Polyline`] keeps. The data
//! plane words every value and places every point
//! ([`ev_live::MachineHealth`]): a frame formats nothing.
//!
//! The column's words sit one chrome bleed in: the memory panel's rows
//! hang their fill that far out of them.

use std::sync::Arc;

use ev_live::{Chart, MachineHealth, MachineWatch};
use ev_ui::polyline::Polyline;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use super::memory::{Panel, Place, Send};
use super::page_shell::{self, Shell};
use crate::icons::Mark;
use crate::theme::{Styles, Type, bleed, role, space};

pub(crate) mod pairing;

/// The width of the host rows' label column.
const LABEL: f32 = 96.0;
/// A chart's box.
pub const CHART: (f32, f32) = (120.0, 28.0);
/// A chart's line.
pub const STROKE: f32 = 1.5;
/// The server build: the caption role in the mono face.
const BUILD: Type = Type {
    mono: true,
    ..Type::CAPTION
};

/// The title row's button that asks the server again, and what it says
/// while it does.
pub const REFRESH: &str = "Refresh";
pub const REFRESHING: &str = "Refreshing\u{2026}";

/// What the page says under its Memory heading.
pub const MEMORY_HELP: &str = "Facts every session on this machine starts with.";

/// The page's state while it is open.
pub struct MachinePage {
    /// The machine, by name.
    pub machine: std::sync::Arc<str>,
    /// Its memory.
    pub memory: Panel,
    /// The page was scrolled in its last frame: the strip, declared
    /// before it, shows its scroll edge. Layout only.
    pub scrolled: bool,
    /// The poll of the machine, while the page shows.
    pub watch: Option<MachineWatch>,
    /// The newest report the page took, and the slot generation it came
    /// from.
    pub health: Arc<MachineHealth>,
    pub taken: u64,
    /// The host rows' charts: load, memory, disk, sessions.
    pub charts: [ChartView; 4],
    /// The page's scroll by its full id, which clips the charts.
    pub clip: Option<Id>,
    /// The explicit refresh ticket, until its discovery and poll end.
    pub refreshing: Option<u64>,
    /// The completed check's endpoint, while the old watch resolves its
    /// actual binding for comparison. None is not an endpoint identity.
    pub memory_check: Option<Arc<ev_live::MemoryConnection>>,
    pub(crate) pairing: Option<pairing::Lookup>,
    pub(crate) pairing_node: Option<Id>,
}

impl MachinePage {
    /// The page of `machine`, before its first poll.
    pub fn new(machine: &str) -> Self {
        Self {
            machine: machine.into(),
            memory: Panel::default(),
            scrolled: false,
            watch: None,
            health: Arc::default(),
            taken: 0,
            charts: Default::default(),
            clip: None,
            refreshing: None,
            memory_check: None,
            pairing: None,
            pairing_node: None,
        }
    }
}

/// A chart on screen: its node, by full id, as the last frame declared
/// it, and its line's quads.
#[derive(Default)]
pub struct ChartView {
    pub node: Option<Id>,
    pub line: Polyline,
}

/// What the reader did in the page in one frame.
#[derive(Default)]
// independent frame actions and scroll state can coexist
#[allow(clippy::struct_excessive_bools)]
pub struct Out {
    /// "Back to app".
    pub back: bool,
    /// "Refresh".
    pub refresh: bool,
    pub(crate) toggle_pairing: bool,
    pub(crate) reveal_pairing: bool,
    /// A change of the machine's memory to send.
    pub memory: Option<Send>,
    /// The first palette mark the page declared and the node that clips
    /// the marks.
    pub marks: Option<(usize, Id)>,
    /// The page is scrolled.
    pub scrolled: bool,
    /// The page's scroll by its full id, which clips the charts.
    pub clip: Option<Id>,
}

/// Declares the page for one frame, `width` wide (the window's less the
/// sidebar's).
pub fn declare(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut MachinePage,
    width: f32,
) -> Out {
    let mut out = Out::default();
    let first = marks.len();
    let machine = std::sync::Arc::clone(&page.machine);
    let health = Arc::clone(&page.health);
    // a refresh says so until the poll it asked for ends
    let refreshing = page
        .refreshing
        .is_some_and(|ticket| health.refreshed < ticket);
    let shell = Shell {
        title: &machine,
        description: (!health.detail.is_empty()).then_some(&*health.detail),
        bleed: bleed::CHROME,
        side: None,
        key: 0,
        scroll_to: None,
        footed: false,
        width,
        action: Some(if refreshing {
            (REFRESHING, false)
        } else {
            (REFRESH, true)
        }),
        secondary_action: Some(
            if page.pairing.as_ref().is_some_and(|lookup| lookup.visible) {
                "Hide code"
            } else {
                "Pair Phone"
            },
        ),
        // the last report stays under it
        notice: health.error.as_deref(),
        back: true,
    };
    let shown = page_shell::page(
        ui,
        styles,
        &shell,
        &mut (marks, page, &mut out),
        (
            |_: &mut Ui, _: &mut (&mut Vec<Mark>, &mut MachinePage, &mut Out)| {},
            |ui: &mut Ui, (marks, page, out): &mut (&mut Vec<Mark>, &mut MachinePage, &mut Out)| {
                if let Some(lookup) = page.pairing.as_ref().filter(|lookup| lookup.visible) {
                    (page.pairing_node, out.reveal_pairing) =
                        lookup
                            .shown
                            .declare(ui, styles, lookup.reveal_until.is_some());
                } else {
                    page.pairing_node = None;
                }
                host(ui, styles, page);
                memory(ui, styles, marks, page, out);
            },
            |_: &mut Ui, _: &mut (&mut Vec<Mark>, &mut MachinePage, &mut Out)| {},
        ),
    );
    out.back = shown.back;
    out.refresh = shown.action;
    out.toggle_pairing = shown.secondary_action;
    out.scrolled = shown.scrolled;
    out.marks = shown.scroll.map(|clip| (first, clip));
    out.clip = shown.scroll;
    out
}

/// The host's rows and the server build.
fn host(ui: &mut Ui, styles: &Styles, page: &mut MachinePage) {
    let health = Arc::clone(&page.health);
    if !health.polled {
        return;
    }
    let edge = (bleed::CHROME, true);
    page_shell::section(ui, styles, ("host", bleed::CHROME), "Host", |ui| {
        if health.host.is_some() {
            let rows = [
                ("load", &health.load),
                ("memory", &health.memory),
                ("disk", &health.disk),
                ("sessions", &health.sessions),
            ];
            let list = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S4);
            ui.container(Id::new("rows"), &list, |ui| {
                for (at, ((label, chart), view)) in
                    rows.into_iter().zip(&mut page.charts).enumerate()
                {
                    metric(ui, styles, (at as u64, label), chart, view);
                }
            });
        }
        page_shell::words(
            ui,
            Id::new("build"),
            &health.build,
            &page_shell::typed(styles, BUILD, role::TEXT_2),
            edge,
        );
    });
}

/// One row of the host: its label, its value, and its chart at the
/// right, which the paint draws in the node it leaves.
fn metric(
    ui: &mut Ui,
    styles: &Styles,
    (at, label): (u64, &str),
    chart: &Chart,
    view: &mut ChartView,
) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(bleed::CHROME, 0.0))
        .gap(space::S16)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("metric").with(at), &row, |ui| {
        let name = Style::row().size(Sizing::Fixed(LABEL), Sizing::FIT);
        ui.container(Id::new("name"), &name, |ui| {
            let ink = page_shell::typed(styles, Type::LABEL, role::TEXT_3);
            ui.label(Id::new("l"), label, &ink, false);
        });
        let value = Style::row()
            .size(Sizing::grow_between(0.0, f32::MAX), Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("value"), &value, |ui| {
            let ink = page_shell::typed(styles, Type::UI, role::TEXT);
            ui.label_truncated(Id::new("l"), &chart.value, &ink);
        });
        let id = Id::new("chart");
        view.node = (!chart.points.is_empty()).then(|| ui.scoped(id));
        let size = Style::row().size(Sizing::Fixed(CHART.0), Sizing::Fixed(CHART.1));
        ui.container(id, &size, |_| {});
    });
}

/// The Memory section: its heading, what it holds, and the panel.
fn memory(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    page: &mut MachinePage,
    out: &mut Out,
) {
    let edge = (bleed::CHROME, true);
    page_shell::section(ui, styles, ("memory", bleed::CHROME), "Memory", |ui| {
        page_shell::words(
            ui,
            Id::new("help"),
            MEMORY_HELP,
            &page_shell::typed(styles, Type::LABEL, role::TEXT_2),
            edge,
        );
        let place = Place {
            session: false,
            scope: "this machine",
        };
        out.memory = super::memory::show(ui, styles, marks, &mut page.memory, &place).send;
    });
}
