//! The Changes view of a session: the files it and its subagents changed,
//! and the net diff or the steps of the file the reader picks.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use ev_gui::{
    AnyElement, Context, DragMoveEvent, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, ListAlignment, ListState, MouseButton, ParentElement,
    ScrollStrategy, Styled, Subscription, UniformListScrollHandle, WeakEntity, Window, div, list,
    prelude::*, px, uniform_list,
};
use ev_protocol::{Item, Transcript};

use super::{Key, PresentChanges, PresentConversation, SessionView};
use crate::cards;
use crate::changes::{self, Changes, Net, Row};
use crate::diff::{self, Diff};
use crate::review::{self, Part, Spot};
use crate::theme;
use crate::tools;

/// A row of the diff pane: a line of the net diff, or the header and a
/// line of one step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PaneRow {
    Net(usize),
    StepHead(usize),
    StepLine(usize, usize),
}

/// The session's last applied event, the sum of its children's, and how
/// many children it follows.
type TotalsStamp = (u64, u64, usize);

/// What the session keeps for Changes: data derived from its transcripts
/// and its servers' answers, and the tab that shows them while it is open.
pub struct Changing {
    /// The changeset, built for the pane and dropped when a transcript changes.
    model: RefCell<Option<Rc<Changes>>>,
    /// Lines added and removed, with the [`SessionView::totals_stamp`]
    /// they were counted at: fold toggles relayout without new edits.
    totals: RefCell<Option<(TotalsStamp, (u64, u64))>>,
    /// What each session's server said of its files.
    pub nets: HashMap<(String, String), Net>,
    /// Net diffs laid out once, by machine, session, and path.
    net_diffs: RefCell<HashMap<(String, String, String), Rc<Diff>>>,
    /// Counts the session's changes that may move the pane's rows; the
    /// tab lays them out again when it draws at a newer count.
    layout: Cell<u64>,
    /// The file-list width, retained while this session is open.
    file_width: f32,
    /// The Changes tab, while it is open.
    pub tab: Option<Entity<ChangesTab>>,
}

impl Changing {
    pub fn new() -> Self {
        Self {
            model: RefCell::new(None),
            totals: RefCell::new(None),
            nets: HashMap::new(),
            net_diffs: RefCell::default(),
            layout: Cell::new(0),
            file_width: FILE_WIDTH,
            tab: None,
        }
    }

    /// Drops cached counts and the changeset when their transcripts change.
    pub fn forget(&self) {
        self.model.replace(None);
        self.totals.replace(None);
    }

    /// Drops the changeset after a relayout; the totals keep while their
    /// stamp holds, as a fold toggle leaves it.
    pub fn forget_model(&self) {
        self.model.replace(None);
    }

    pub fn open(&self) -> bool {
        self.tab.is_some()
    }
}

/// The Changes tab: what the reader picked and where they are. It reads
/// everything else from its session, so it holds no second copy.
pub struct ChangesTab {
    session: WeakEntity<SessionView>,
    /// The session's layout count the rows were laid out at.
    laid_out: Option<u64>,
    /// Draws the tab again when its session changes.
    _session: Subscription,
    /// The file the pane shows, by its place in the changeset.
    pub selected: usize,
    /// Whether the pane shows the steps rather than the net diff.
    pub steps: bool,
    pane: ListState,
    pane_rows: Vec<(PaneRow, u64)>,
    scroll: UniformListScrollHandle,
    pub focus: FocusHandle,
    /// The pane takes the keys at the next frame, as when /changes opens it.
    pub focus_pending: bool,
}

impl ChangesTab {
    fn new(session: &Entity<SessionView>, cx: &mut Context<Self>) -> Self {
        Self {
            session: session.downgrade(),
            laid_out: None,
            _session: cx.observe(session, |_, _, cx| cx.notify()),
            selected: 0,
            steps: false,
            pane: ListState::new(0, ListAlignment::Top, px(400.)),
            pane_rows: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            focus_pending: false,
        }
    }

    /// Picks a file, or moves by `delta` files; the list keeps it in view.
    pub fn pick_file(&mut self, file: Option<usize>, delta: isize, cx: &mut Context<Self>) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let session = session.read(cx);
        let model = session.changes_model();
        let next = file.unwrap_or_else(|| model.step(self.selected, delta));
        if next != self.selected {
            self.selected = next;
            if let Some(row) = model.row_of(next) {
                self.scroll.scroll_to_item(row, ScrollStrategy::Center);
            }
            self.pane.reset(0);
            self.pane_rows.clear();
            self.relayout(session);
            cx.notify();
        }
    }

    pub fn set_steps(&mut self, steps: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.upgrade() else {
            return;
        };
        if self.steps != steps {
            self.steps = steps;
            self.pane.reset(0);
            self.pane_rows.clear();
            self.relayout(session.read(cx));
            cx.notify();
        }
    }

    /// Lays the pane's rows out again and measures only those that
    /// changed, as the transcript does.
    fn relayout(&mut self, session: &SessionView) {
        self.laid_out = Some(session.changing.layout.get());
        let model = session.changes_model();
        let mut rows = Vec::new();
        if let Some(file) = model.files.get(self.selected) {
            if self.steps {
                for (ix, step) in file.steps.iter().enumerate() {
                    rows.push(PaneRow::StepHead(ix));
                    let lines = session
                        .step_diff(&model, *step)
                        .map_or(0, |d| d.lines.len());
                    rows.extend((0..lines).map(|line| PaneRow::StepLine(ix, line)));
                }
            } else if let Ok(Some((diff, _))) = session.net_diff_for(&model, self.selected) {
                rows.extend((0..diff.lines.len()).map(PaneRow::Net));
            }
        }
        let rows: Vec<(PaneRow, u64)> = rows
            .into_iter()
            .map(|row| (row, session.pane_shape(&model, self.selected, row)))
            .collect();
        let old = &self.pane_rows;
        let (prefix, suffix) = crate::collections::common_ends(old, &rows);
        if prefix + suffix != old.len() || old.len() != rows.len() {
            self.pane
                .splice(prefix..old.len() - suffix, rows.len() - prefix - suffix);
        }
        self.pane_rows = rows;
    }
}

impl ev_gui::Render for ChangesTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_pending) {
            self.focus.focus(window);
        }
        let tab = cx.entity();
        let Some(session) = self.session.upgrade() else {
            return div().into_any_element();
        };
        let view = session.read(cx);
        if self.laid_out != Some(view.changing.layout.get()) {
            self.relayout(view);
        }
        // fills a workbench pane, and grows in a session's own column.
        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(view.render_changes(self, &session, &tab))
            .into_any_element()
    }
}

/// The height of a row of the file list.
const FILE_ROW: f32 = 26.;
const FILE_WIDTH: f32 = 300.;

#[derive(Clone)]
struct FileListResizing(Entity<SessionView>);

impl ev_gui::Render for FileListResizing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ev_gui::Empty
    }
}

impl SessionView {
    /// Opens the Changes tab, or asks it for the keys when it is open.
    pub(crate) fn open_changes(&mut self, cx: &mut Context<Self>) -> Entity<ChangesTab> {
        let tab = self.changes_view(cx);
        tab.update(cx, |tab, cx| {
            tab.focus_pending = true;
            cx.notify();
        });
        tab
    }

    /// The Changes tab's view, made without taking the keys, as a restored
    /// tab drawn out of focus needs; making it asks every session's server
    /// for its net changes.
    pub(crate) fn changes_view(&mut self, cx: &mut Context<Self>) -> Entity<ChangesTab> {
        if let Some(tab) = &self.changing.tab {
            return tab.clone();
        }
        if !self.presentation.managed {
            self.files.visible = false;
        }
        let session = cx.entity();
        let tab = cx.new(|cx| ChangesTab::new(&session, cx));
        self.changing.tab = Some(tab.clone());
        self.changing.forget();
        self.sync_children(cx);
        self.fetch_nets(cx);
        cx.notify();
        tab
    }

    /// Closes the Changes tab; its picks go with it.
    pub(crate) fn close_changes(&mut self, cx: &mut Context<Self>) {
        if self.changing.tab.take().is_none() {
            return;
        }
        self.changing.forget();
        self.sync_children(cx);
        if !self.presentation.managed {
            self.refocus = super::naming::Refocus::Box;
        }
        cx.notify();
    }

    /// Changes covers the transcript only in a session view of its own;
    /// in the workbench it is a tab beside it.
    pub(super) fn changes_in_feed(&self) -> bool {
        !self.presentation.managed && self.changing.open()
    }

    /// Shows Changes without a window, as a command does; in the workbench
    /// the tab opens or takes the keys, and on its own the view toggles.
    pub(crate) fn switch_changes(&mut self, cx: &mut Context<Self>) {
        if self.presentation.managed {
            cx.emit(PresentChanges);
        } else if self.changing.open() {
            self.close_changes(cx);
        } else {
            self.open_changes(cx);
        }
    }

    /// The bar button and Cmd-Shift-C: as [`Self::switch_changes`], and
    /// closing the view on its own gives the keys back to the box.
    pub fn toggle_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attaching.markup.is_some() {
            return;
        }
        let close = !self.presentation.managed && self.changing.open();
        self.switch_changes(cx);
        if close {
            self.focus_box(window, cx);
        }
    }

    /// Esc in Changes, or a step's link: back to the transcript. On its
    /// own the view closes; a tab stays and its session takes the keys.
    fn leave_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.presentation.managed {
            cx.emit(PresentConversation);
        } else {
            self.close_changes(cx);
            self.focus_box(window, cx);
        }
    }

    /// The bar needs counts, not the pane's file paths and edit history.
    /// It counts the children followed now; Changes follows them all.
    pub(super) fn change_totals(&self) -> (u64, u64) {
        let stamp = self.totals_stamp();
        if let Some((at, totals)) = *self.changing.totals.borrow()
            && at == stamp
        {
            return totals;
        }
        let totals = if let Some(model) = self.changing.model.borrow().as_ref() {
            model.totals()
        } else {
            std::iter::once(&self.transcript)
                .chain(self.children.values().map(|child| &child.transcript))
                .map(changes::totals)
                .fold((0, 0), |(added, removed), (a, r)| (added + a, removed + r))
        };
        self.changing.totals.replace(Some((stamp, totals)));
        totals
    }

    /// What the totals depend on: the events applied to the session and
    /// to each child it follows.
    fn totals_stamp(&self) -> TotalsStamp {
        let children = self.children.values().map(|c| c.transcript.state.last_seq);
        (
            self.transcript.state.last_seq,
            children.clone().sum(),
            self.children.len(),
        )
    }

    /// The changeset, built from the session and the children it follows.
    pub(super) fn changes_model(&self) -> Rc<Changes> {
        if let Some(model) = self.changing.model.borrow().as_ref() {
            return Rc::clone(model);
        }
        let _trace = crate::perf::span(c"changes");
        let mut sources = vec![changes::Source {
            machine: self.machine.clone(),
            session: self.id.clone(),
            call: None,
            label: "this session".into(),
            cwd: self.transcript.state.session.cwd.clone(),
        }];
        let mut transcripts: Vec<&Transcript> = vec![&self.transcript];
        let mut calls: Vec<_> = self.children.keys().copied().collect();
        calls.sort_unstable();
        for call in calls {
            let child = &self.children[&call];
            sources.push(changes::Source {
                machine: child.machine.clone(),
                session: child.session.clone(),
                call: Some(call),
                label: self.child_label(call, &child.transcript),
                cwd: child.transcript.state.session.cwd.clone(),
            });
            transcripts.push(&child.transcript);
        }
        let model = Rc::new(changes::build(sources, &transcripts));
        self.changing.model.replace(Some(Rc::clone(&model)));
        model
    }

    /// A child's name in the view: its title, else its task.
    fn child_label(&self, call: (usize, usize), t: &Transcript) -> String {
        if !t.state.title.is_empty() {
            return review::short(&t.state.title, 40);
        }
        match self.transcript.item(call.0, call.1) {
            Some(Item::Tool(tool)) => review::short(&tools::hint(&tool.call), 40),
            _ => "a subagent".into(),
        }
    }

    /// Asks each session's server for its net changes, in the background.
    pub(super) fn fetch_nets(&mut self, cx: &mut Context<Self>) {
        let model = self.changes_model();
        for source in &model.sources {
            let key = (source.machine.clone(), source.session.clone());
            let client = if source.machine == self.machine {
                Some(self.client.clone())
            } else {
                self.clients.borrow().get(&source.machine).cloned()
            };
            let Some(client) = client else {
                self.changing.nets.insert(
                    key,
                    Net::Failed(format!("{} is not listed", source.machine)),
                );
                continue;
            };
            self.changing.nets.insert(key.clone(), Net::Loading);
            let session = source.session.clone();
            cx.spawn(async move |this, cx| {
                let answer = cx
                    .background_executor()
                    .spawn(async move { client.changes(&session) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    let net = match answer {
                        Ok(files) => Net::Ready(files),
                        Err(err) => Net::Failed(err.to_string()),
                    };
                    view.changing.net_diffs.borrow_mut().clear();
                    view.changing.nets.insert(key, net);
                    view.relayout_pane();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// The net diff of the file at `path`, when the server sent one.
    pub(super) fn net_diff_of(&self, path: &str) -> Option<Rc<Diff>> {
        let model = self.changes_model();
        let file = model.files.iter().position(|f| f.path == path)?;
        Some(self.net_diff_for(&model, file).ok()??.0)
    }

    pub(super) fn net_diff_for(
        &self,
        model: &Changes,
        file: usize,
    ) -> Result<Option<(Rc<Diff>, String)>, String> {
        let Some(file) = model.files.get(file) else {
            return Ok(None);
        };
        let Some(change) = changes::net_of(&self.changing.nets, model, file)? else {
            return Ok(None);
        };
        let Some(net) = &change.net else {
            return Ok(None);
        };
        let source = &model.sources[file.sources[0]];
        let key = (
            source.machine.clone(),
            source.session.clone(),
            file.path.clone(),
        );
        let diff = self
            .changing
            .net_diffs
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| Rc::new(diff::from_facts(net)))
            .clone();
        Ok(Some((diff, change.note.clone())))
    }

    /// The diff of a step: a call of the session or of a child.
    pub(super) fn step_diff(&self, model: &Changes, step: changes::Step) -> Option<Rc<Diff>> {
        let source = model.sources.get(step.source)?;
        let (t, key) = match source.call {
            None => (&self.transcript, Key::top(step.entry, step.item)),
            Some(call) => (
                &self.children.get(&call)?.transcript,
                Key::child(call, step.entry, step.item),
            ),
        };
        match &self.tool_view(key, t.tool(step.entry, step.item)?).body {
            tools::Body::Diff(diff) => Some(Rc::clone(diff)),
            _ => None,
        }
    }

    /// Asks the open tab to lay its rows out again when it next draws.
    pub(super) fn relayout_pane(&self) {
        let layout = &self.changing.layout;
        layout.set(layout.get().wrapping_add(1));
    }

    /// The spot of a pane row's line, where its comments show.
    fn pane_spot(model: &Changes, selected: usize, row: PaneRow) -> Option<(Spot, Option<String>)> {
        let file = model.files.get(selected)?;
        match row {
            PaneRow::Net(line) => Some((
                Spot {
                    entry: review::NET,
                    item: review::path_key(&file.path),
                    part: Part::Line(line),
                },
                Some(file.path.clone()),
            )),
            PaneRow::StepLine(step, line) => {
                let step = file.steps.get(step)?;
                // only this session's calls take comments; a child's are
                // its own session's.
                model.sources.get(step.source)?.call.is_none().then_some((
                    Spot {
                        entry: step.entry,
                        item: step.item,
                        part: Part::Line(line),
                    },
                    None,
                ))
            }
            PaneRow::StepHead(_) => None,
        }
    }

    fn pane_shape(&self, model: &Changes, selected: usize, row: PaneRow) -> u64 {
        let Some((spot, _)) = Self::pane_spot(model, selected, row) else {
            return 0;
        };
        let composing = self
            .reviewing
            .composing
            .as_ref()
            .filter(|c| c.spot == spot)
            .map_or(0, |_| 1);
        self.reviewing.placement.row_shape(spot.row()) ^ composing
    }

    /// The Changes view: the file list and the pane of the picked file.
    pub(super) fn render_changes(
        &self,
        tab: &ChangesTab,
        view: &Entity<Self>,
        tab_view: &Entity<ChangesTab>,
    ) -> AnyElement {
        let model = self.changes_model();
        let (key_view, key_tab) = (view.clone(), tab_view.clone());
        let resizing = view.clone();
        let panel = div()
            .id("changes")
            .debug_selector(|| "session-changes".into())
            .track_focus(&tab.focus)
            .on_key_down(move |e, window, cx| changes_key(e, &key_view, &key_tab, window, cx))
            .on_drag_move(move |event: &DragMoveEvent<FileListResizing>, _, cx| {
                if event.drag(cx).0 == resizing {
                    let room = f32::from(event.bounds.size.width) * 0.7;
                    let width = f32::from(event.event.position.x - event.bounds.left());
                    resizing.update(cx, |view, cx| {
                        view.changing.file_width = width.clamp(180_f32.min(room), room);
                        cx.notify();
                    });
                }
            })
            .on_drop(|_: &FileListResizing, _, _| {})
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0();
        if model.files.is_empty() {
            return panel.child(
                div()
                    .debug_selector(|| "empty-changes".into())
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(320.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .text_sm()
                            .text_color(theme::text())
                            .child("No files changed yet")
                            .child(div().text_color(theme::muted()).child(
                                "File edits recorded by this session and its subagents appear here.",
                            )),
                    ),
            ).into_any_element();
        }
        panel
            .child(self.file_list(&model, tab, view, tab_view))
            .child(self.pane(&model, tab, view, tab_view))
            .into_any_element()
    }

    fn file_list(
        &self,
        model: &Rc<Changes>,
        tab: &ChangesTab,
        view: &Entity<Self>,
        tab_view: &Entity<ChangesTab>,
    ) -> AnyElement {
        let rows_model = Rc::clone(model);
        let rows_view = tab_view.clone();
        let reset = view.clone();
        let selected = tab.selected;
        let rows = uniform_list("changed-files", model.rows.len(), move |range, _, _| {
            range
                .map(|ix| file_row(&rows_model, ix, selected, &rows_view))
                .collect::<Vec<_>>()
        })
        .track_scroll(tab.scroll.clone())
        .size_full();
        div()
            .debug_selector(|| "changed-files".into())
            .relative()
            .w(px(self.changing.file_width))
            .max_w(ev_gui::relative(0.7))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme::border())
            .child(rows)
            .child(
                div()
                    .id("changed-files-resize")
                    .debug_selector(|| "changed-files-resize".into())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-3.))
                    .w(px(6.))
                    .cursor_col_resize()
                    .hover(|s| s.bg(theme::border()))
                    .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                        cx.stop_propagation();
                        if event.click_count == 2 {
                            reset.update(cx, |view, cx| {
                                view.changing.file_width = FILE_WIDTH;
                                cx.notify();
                            });
                        }
                    })
                    .on_drag(FileListResizing(view.clone()), |drag, _, _, cx| {
                        cx.new(|_| drag.clone())
                    }),
            )
            .into_any_element()
    }

    fn pane(
        &self,
        model: &Rc<Changes>,
        tab: &ChangesTab,
        view: &Entity<Self>,
        tab_view: &Entity<ChangesTab>,
    ) -> AnyElement {
        let Some(file) = model.files.get(tab.selected) else {
            return div().flex_1().into_any_element();
        };
        let mut notes = Vec::new();
        if !tab.steps {
            match self.net_diff_for(model, tab.selected) {
                Err(why) => notes.push(format!("No net diff: {why}")),
                Ok(Some((_, note))) if !note.is_empty() => notes.push(note),
                Ok(Some(_)) => {}
                Ok(None) => notes.push(self.missing_net(model, file)),
            }
        }
        let (rows_view, rows_tab) = (view.clone(), tab_view.clone());
        let pane = list(tab.pane.clone(), move |ix, _, cx| {
            rows_view
                .read(cx)
                .pane_row(rows_tab.read(cx), ix, &rows_view)
        })
        .flex_1();
        div()
            .debug_selector(|| "changes-diff".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(Self::pane_head(model, file, tab, view, tab_view))
            .children(notes.into_iter().map(|note| {
                div()
                    .px_6()
                    .pb_2()
                    .text_xs()
                    .text_color(theme::accent())
                    .child(note)
            }))
            .child(crate::cards::layer(pane))
            .into_any_element()
    }

    /// Why a file shows no net diff yet.
    fn missing_net(&self, model: &Changes, file: &changes::File) -> String {
        match changes::net_of(&self.changing.nets, model, file) {
            Ok(Some(change)) if !change.note.is_empty() => change.note.clone(),
            Ok(Some(_)) => "No net change".into(),
            Ok(None) => {
                let source = &model.sources[file.sources[0]];
                match self
                    .changing
                    .nets
                    .get(&(source.machine.clone(), source.session.clone()))
                {
                    Some(Net::Ready(_)) => "The server does not list this file".into(),
                    _ => "Asking the server".into(),
                }
            }
            Err(why) => why,
        }
    }

    fn pane_head(
        model: &Changes,
        file: &changes::File,
        tab: &ChangesTab,
        view: &Entity<Self>,
        tab_view: &Entity<ChangesTab>,
    ) -> AnyElement {
        let shown = tab.steps;
        let tab = |id: &'static str, label: &'static str, steps: bool| {
            let tab_view = tab_view.clone();
            let active = shown == steps;
            cards::clickable(id)
                .px_2()
                .py_0p5()
                .rounded_md()
                .text_xs()
                .when(active, |b| {
                    b.bg(theme::selected()).text_color(theme::text())
                })
                .when(!active, |b| {
                    b.text_color(theme::muted()).hover(|b| b.bg(theme::hover()))
                })
                .on_click(move |_, _, cx| tab_view.update(cx, |t, cx| t.set_steps(steps, cx)))
                .child(label)
        };
        let who: Vec<&str> = file
            .sources
            .iter()
            .filter_map(|s| model.sources.get(*s).map(|s| s.label.as_str()))
            .collect();
        div()
            .px_6()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .font_family(theme::MONO)
                    .text_xs()
                    .text_color(theme::text())
                    .child(cards::PathText::new(crate::inspector::workspace_path(
                        &file.path,
                        &model.groups[file.group].dir,
                    ))),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!(
                        "by {}{}",
                        who.join(", "),
                        if file.steps.iter().any(|s| s.human) {
                            " (includes human edits)"
                        } else {
                            ""
                        }
                    )),
            )
            .child(div().flex_1())
            .child({
                let view = view.clone();
                let source = &model.sources[file.sources[0]];
                let key = Key {
                    call: source.call,
                    entry: 0,
                    item: 0,
                };
                let path = file.path.clone();
                cards::clickable("edit-file")
                    .text_xs()
                    .child("Edit")
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.open_file(key, &path, 1, cx));
                    })
            })
            .child(tab("tab-net", "Net", false))
            .child(tab("tab-steps", "Steps", true))
            .into_any_element()
    }

    fn pane_row(&self, tab: &ChangesTab, ix: usize, view: &Entity<Self>) -> AnyElement {
        let model = self.changes_model();
        let Some(&(row, _)) = tab.pane_rows.get(ix) else {
            return div().into_any_element();
        };
        let Some(file) = model.files.get(tab.selected) else {
            return div().into_any_element();
        };
        let (diff, line, first, last) = match row {
            PaneRow::StepHead(step) => return self.step_head(&model, file, step, view),
            PaneRow::Net(line) => match self.net_diff_for(&model, tab.selected) {
                Ok(Some((diff, _))) => {
                    let n = diff.lines.len();
                    (diff, line, line == 0, line + 1 == n)
                }
                _ => return div().into_any_element(),
            },
            PaneRow::StepLine(step, line) => {
                let Some(diff) = file
                    .steps
                    .get(step)
                    .and_then(|s| self.step_diff(&model, *s))
                else {
                    return div().into_any_element();
                };
                let n = diff.lines.len();
                (diff, line, line == 0, line + 1 == n)
            }
        };
        let extra = match Self::pane_spot(&model, tab.selected, row) {
            Some((spot, path)) => self.pane_extra(ix, spot, path, view),
            None => diff::Extra::default(),
        };
        let id = ElementId::NamedInteger("pane".into(), ix as u64);
        div()
            .px_6()
            .child(diff::row(
                &diff,
                id,
                line,
                diff::Edge { first, last },
                extra,
            ))
            .into_any_element()
    }

    fn pane_extra(
        &self,
        ix: usize,
        spot: Spot,
        path: Option<String>,
        view: &Entity<Self>,
    ) -> diff::Extra {
        let Part::Line(line) = spot.part else {
            return diff::Extra::default();
        };
        let composing = self.reviewing.composing.as_ref().is_some_and(|c| {
            c.spot.entry == spot.entry
                && c.spot.item == spot.item
                && matches!(c.spot.part, Part::Line(end) if (c.from.unwrap_or(end)..=end).contains(&line))
        });
        let id = ElementId::NamedInteger("pane-comment".into(), ix as u64);
        let button = {
            let view = view.clone();
            crate::comments::button(
                id,
                Box::new(move |e, window, cx| {
                    let extend = e.modifiers().shift;
                    let path = path.clone();
                    view.update(cx, |v, cx| v.compose_at(spot, path, extend, window, cx));
                }),
            )
        };
        diff::Extra {
            button: Some(button),
            selected: composing
                || self
                    .reviewing
                    .placement
                    .in_range(spot.entry, spot.item, line),
            below: self.below(ix + 1_000_000, spot, view),
            on_hover: None,
        }
    }

    fn step_head(
        &self,
        model: &Changes,
        file: &changes::File,
        step: usize,
        view: &Entity<Self>,
    ) -> AnyElement {
        let Some(s) = file.steps.get(step) else {
            return div().into_any_element();
        };
        let who = model.sources.get(s.source);
        let label = who.map_or("", |w| w.label.as_str());
        let turn = if s.human {
            "human file edit".into()
        } else {
            match who.and_then(|w| w.call) {
                None => format!("turn {}", self.turn_number(s.entry)),
                Some(_) => "its subagent".into(),
            }
        };
        let jump = {
            let view = view.clone();
            let (source_call, entry, item) = (who.and_then(|w| w.call), s.entry, s.item);
            move |_: &ev_gui::ClickEvent, window: &mut Window, cx: &mut ev_gui::App| {
                view.update(cx, |v, cx| {
                    v.leave_changes(window, cx);
                    match source_call {
                        None => v.jump((entry, item), cx),
                        Some(call) => v.jump(call, cx),
                    }
                });
            }
        };
        div()
            .px_6()
            .pt(px(if step == 0 { 4. } else { 14. }))
            .pb_1()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(
                div()
                    .text_color(theme::muted())
                    .child(format!("Step {}: {label} in {turn}", step + 1)),
            )
            .child(
                div()
                    .text_color(theme::added())
                    .child(format!("+{}", s.added)),
            )
            .child(
                div()
                    .text_color(theme::removed())
                    .child(format!("-{}", s.removed)),
            )
            .child(div().flex_1())
            .child(
                cards::clickable(ElementId::NamedInteger("step-jump".into(), step as u64))
                    .px_1()
                    .rounded_sm()
                    .text_color(theme::link())
                    .hover(|b| b.bg(theme::hover()))
                    .on_click(jump)
                    .child("Show in transcript"),
            )
            .into_any_element()
    }
}

/// j and k move through the files, Enter switches between the net diff
/// and the steps, and Esc goes back to the transcript.
fn changes_key(
    e: &KeyDownEvent,
    session: &Entity<SessionView>,
    tab: &Entity<ChangesTab>,
    window: &mut Window,
    cx: &mut ev_gui::App,
) {
    if e.keystroke.modifiers.modified() {
        return;
    }
    // the typed character, so that letters follow the layout.
    let key = &e.keystroke;
    let typed = match key.key.as_str() {
        "down" | "up" | "enter" | "escape" => key.key.as_str(),
        other => key.key_char.as_deref().unwrap_or(other),
    };
    match typed {
        "j" | "down" => tab.update(cx, |t, cx| t.pick_file(None, 1, cx)),
        "k" | "up" => tab.update(cx, |t, cx| t.pick_file(None, -1, cx)),
        "enter" => tab.update(cx, |t, cx| t.set_steps(!t.steps, cx)),
        "escape" => session.update(cx, |v, cx| v.leave_changes(window, cx)),
        _ => return,
    }
    cx.stop_propagation();
}

/// A row of the file list: a group's machine and directory, or a file
/// with its line counts.
fn file_row(model: &Changes, ix: usize, selected: usize, view: &Entity<ChangesTab>) -> AnyElement {
    let base = div()
        .w_full()
        .h(px(FILE_ROW))
        .px_3()
        .flex()
        .items_center()
        .gap_2();
    match model.rows.get(ix) {
        Some(Row::Group(g)) => {
            let group = &model.groups[*g];
            let session = model
                .sources
                .iter()
                .find(|s| s.machine == group.machine && s.cwd == group.dir)
                .map_or("", |s| super::short(&s.session));
            base.pt_1()
                .text_xs()
                .text_color(theme::faint())
                .child(div().min_w_0().truncate().child(format!(
                    "{}  {}  {}",
                    group.machine,
                    session,
                    crate::inspector::tilde(&group.dir)
                )))
                .into_any_element()
        }
        Some(Row::File(f)) => {
            let file = &model.files[*f];
            let view = view.clone();
            let f = *f;
            let short = crate::inspector::workspace_path(&file.path, &model.groups[file.group].dir);
            cards::clickable(ElementId::NamedInteger("file".into(), ix as u64))
                .w_full()
                .h(px(FILE_ROW))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .when(f == selected, |b| b.bg(theme::selected()))
                .when(f != selected, |b| b.hover(|b| b.bg(theme::hover())))
                .on_click(move |_, _, cx| view.update(cx, |v, cx| v.pick_file(Some(f), 0, cx)))
                // the directory gives way first; the file name stays.
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .child(cards::PathText::new(short).directory_color(theme::faint())),
                )
                .children((file.sources.len() > 1).then(|| {
                    div()
                        .flex_none()
                        .text_color(theme::faint())
                        .child(format!("{} sessions", file.sources.len()))
                }))
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::added())
                        .child(format!("+{}", file.added)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(theme::removed())
                        .child(format!("-{}", file.removed)),
                )
                .into_any_element()
        }
        None => base.into_any_element(),
    }
}

#[cfg(test)]
impl SessionView {
    /// Opens a comment on the first line of the tab's first step, as the
    /// line's button does, and writes `text` in it.
    pub(crate) fn comment_in_changes(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // drafts stay in memory, not in the state directory.
        self.reviewing.drafts = crate::review::Drafts::load_from(None);
        let tab = self.changing.tab.clone().expect("an open tab");
        let (selected, rows) = {
            let tab = tab.read(cx);
            (tab.selected, tab.pane_rows.clone())
        };
        let model = self.changes_model();
        // the first line a comment can quote; a hunk header quotes nothing.
        for (row, _) in rows {
            if let Some((spot, path)) = Self::pane_spot(&model, selected, row) {
                self.compose_at(spot, path, false, window, cx);
                if self.reviewing.composing.is_some() {
                    break;
                }
            }
        }
        self.reviewing
            .comment_editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
    }

    /// Applies session events as the feed does.
    pub(crate) fn apply_events(&mut self, events: Vec<ev_protocol::Event>, cx: &mut Context<Self>) {
        let batch = events
            .into_iter()
            .map(|event| crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event))))
            .collect();
        self.apply(batch, cx);
    }

    /// Adds the open comment to the composer's drafts; how many it holds.
    pub(crate) fn add_changes_comment(&mut self, cx: &mut Context<Self>) -> usize {
        self.add_comment(cx);
        self.draft_count()
    }
}

#[cfg(test)]
mod empty_tests {
    use super::*;
    use ev_gui::TestAppContext;

    fn drag_sidebar(
        cx: &mut ev_gui::VisualTestContext,
        grip: ev_gui::Point<ev_gui::Pixels>,
        target: ev_gui::Point<ev_gui::Pixels>,
    ) {
        cx.simulate_mouse_down(grip, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(
            grip + ev_gui::point(px(10.), px(0.)),
            MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_move(target, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_up(target, MouseButton::Left, ev_gui::Modifiers::default());
        cx.run_until_parked();
    }

    fn reset_sidebar(cx: &mut ev_gui::VisualTestContext, grip: ev_gui::Point<ev_gui::Pixels>) {
        cx.simulate_event(ev_gui::MouseDownEvent {
            button: MouseButton::Left,
            position: grip,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_mouse_up(grip, MouseButton::Left, ev_gui::Modifiers::default());
        cx.run_until_parked();
    }

    #[ev_gui::test]
    fn empty_changes_fills_the_panel_and_escape_returns_to_conversation(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = crate::session::closed_view("test", "session", cx);
            view.open_changes(cx);
            view
        });
        for width in [1000., 600.] {
            cx.simulate_resize(ev_gui::size(px(width), px(800.)));
            cx.run_until_parked();
            let panel = cx.debug_bounds("session-changes").expect("changes panel");
            let empty = cx.debug_bounds("empty-changes").expect("empty message");
            assert_eq!(
                panel.size.width, empty.size.width,
                "no empty file-list column"
            );
            assert_eq!(panel.left(), empty.left());
        }
        let focus = view.read_with(cx, |view, cx| {
            view.changes_tab().unwrap().read(cx).focus.clone()
        });
        cx.update(|window, _| window.focus(&focus));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!view.read_with(cx, |view, _| view.changing.open()));
        view.update(cx, |view, cx| {
            view.open_changes(cx);
            let events = super::super::fixture::diff_session(1, 1)
                .into_iter()
                .map(|event| {
                    crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))
                })
                .collect();
            view.apply(events, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let files = cx
            .debug_bounds("changed-files")
            .expect("recorded edits replace the empty state");
        let panel = cx.debug_bounds("session-changes").unwrap();
        assert_eq!(files.size.width, px(FILE_WIDTH).min(panel.size.width * 0.7));
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        let panel = cx.debug_bounds("session-changes").unwrap();
        let grip = cx.debug_bounds("changed-files-resize").unwrap().center();
        let target = ev_gui::point(panel.left() + px(480.), grip.y);
        drag_sidebar(cx, grip, target);
        assert_eq!(
            cx.debug_bounds("changed-files").unwrap().size.width,
            px(480.)
        );
        assert_eq!(
            cx.debug_bounds("changes-diff").unwrap().size.width,
            panel.size.width - px(480.),
        );

        // the preferred width survives hiding Changes and a narrow window.
        view.update(cx, |view, cx| {
            view.close_changes(cx);
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.open_changes(cx);
            cx.notify();
        });
        cx.simulate_resize(ev_gui::size(px(500.), px(800.)));
        cx.run_until_parked();
        let panel = cx.debug_bounds("session-changes").unwrap();
        let files = cx.debug_bounds("changed-files").unwrap();
        assert!(files.size.width <= panel.size.width * 0.7 + px(1.));
        cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("changed-files").unwrap().size.width,
            px(480.)
        );
        let panel = cx.debug_bounds("session-changes").unwrap();
        for (offset, expected) in [(-100., px(180.)), (1200., panel.size.width * 0.7)] {
            let grip = cx.debug_bounds("changed-files-resize").unwrap().center();
            let target = ev_gui::point(panel.left() + px(offset), grip.y);
            drag_sidebar(cx, grip, target);
            let width = cx.debug_bounds("changed-files").unwrap().size.width;
            assert!((width - expected).abs() <= px(1.));
            cx.simulate_mouse_move(grip, MouseButton::Left, ev_gui::Modifiers::default());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("changed-files").unwrap().size.width, width);
        }
        let grip = cx.debug_bounds("changed-files-resize").unwrap().center();
        reset_sidebar(cx, grip);
        assert_eq!(
            cx.debug_bounds("changed-files").unwrap().size.width,
            px(FILE_WIDTH)
        );
    }
}
