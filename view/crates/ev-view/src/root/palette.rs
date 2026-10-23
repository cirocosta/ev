//! Cmd-K: one box that finds sessions, commands, actions and machines.
//! Nothing of it exists while it is closed; it reads the listing once
//! when it opens and filters that copy as the reader types.

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::*, px,
};

use super::Root;
use crate::editor::{Editor, EditorEvent};
use crate::theme;

/// How many matches show; the rest wait for a sharper query.
const SHOWN: usize = 10;

/// What a row of the palette does.
#[derive(Clone)]
pub(super) enum Target {
    Session(super::Key),
    /// A slash command, written into the open session's box.
    Command(&'static str),
    /// A file of the open session's workspace, by its relative path.
    File(String),
    Action(std::rc::Rc<dyn gpui::Action>),
    Machine(String),
}

#[derive(Clone)]
pub(super) struct Item {
    kind: &'static str,
    label: SharedString,
    detail: SharedString,
    /// What the query matches: the label and detail, lowercased once.
    key: String,
    target: Target,
}

impl Item {
    fn new(kind: &'static str, label: String, detail: String, target: Target) -> Self {
        // lowered in place when ASCII: a palette opens with an item per session.
        let mut key = format!("{label} {detail}");
        if key.is_ascii() {
            key.make_ascii_lowercase();
        } else {
            key = key.to_lowercase();
        }
        Self {
            kind,
            label: label.into(),
            detail: detail.into(),
            key,
            target,
        }
    }
}

/// Whether the palette shows.
pub(super) enum State {
    Closed,
    /// It opens at the next frame, which has the window it needs: over
    /// everything, or over the open session's files.
    Wanted(Mode),
    /// The palette and the root's subscription to it, held while it shows.
    Open(Entity<Palette>, #[allow(dead_code)] gpui::Subscription),
}

impl State {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, State::Closed)
    }
}

/// What the palette finds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Everything,
    Files,
}

pub(super) enum PaletteEvent {
    Run(Target),
    Close,
}

pub(super) struct Palette {
    items: Vec<Item>,
    /// Indices of `items` that match the query, best first.
    shown: Vec<usize>,
    /// The query last filtered by, trimmed and lowercased, and every
    /// item it matched with its score, in item order: a longer query
    /// matches only among those.
    last: Option<String>,
    matched: Vec<(u32, usize)>,
    selected: usize,
    query: Entity<Editor>,
    /// What shows instead of rows: files still loading, or why they failed.
    note: Option<SharedString>,
    _subscriptions: [gpui::Subscription; 2],
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    pub(super) fn new(
        items: Vec<Item>,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hint = match mode {
            Mode::Everything => "Sessions, commands, machines",
            Mode::Files => "Files of this session's workspace",
        };
        let query = cx.new(|cx| {
            let mut editor = Editor::new(hint, cx).single_line();
            // up and down move the highlight instead of the cursor.
            editor.set_suggesting(true);
            editor
        });
        window.focus(&gpui::Focusable::focus_handle(query.read(cx), cx));
        let keys = cx.subscribe(&query, |this: &mut Self, _, event, cx| match event {
            EditorEvent::Send | EditorEvent::Queue | EditorEvent::Complete => this.run(cx),
            EditorEvent::Interrupt => cx.emit(PaletteEvent::Close),
            EditorEvent::Move(delta) => this.move_by(*delta, cx),
            EditorEvent::Pasted | EditorEvent::EditDraft => {}
        });
        let typed = cx.observe(&query, |this: &mut Self, query, cx| {
            let text = query.read(cx).text().to_string();
            this.filter(&text);
            cx.notify();
        });
        let mut palette = Self {
            items,
            shown: Vec::new(),
            last: None,
            matched: Vec::new(),
            selected: 0,
            query,
            note: (mode == Mode::Files).then(|| "Loading files...".into()),
            _subscriptions: [keys, typed],
        };
        palette.filter("");
        palette
    }

    /// Takes the files once they arrive, or why they did not.
    pub(super) fn set_files(&mut self, files: Result<Vec<Item>, String>, cx: &mut Context<Self>) {
        match files {
            Ok(items) => {
                self.items = items;
                // the last matches index the old items.
                self.last = None;
                self.note = None;
                let text = self.query.read(cx).text().to_string();
                self.filter(&text);
            }
            Err(error) => self.note = Some(error.into()),
        }
        cx.notify();
    }

    fn filter(&mut self, query: &str) {
        let query = query.trim().to_lowercase();
        let narrower = self
            .last
            .as_ref()
            .is_some_and(|l| query.starts_with(l.as_str()));
        self.matched = if narrower {
            narrow(&self.items, self.matched.iter().map(|&(_, i)| i), &query)
        } else {
            narrow(&self.items, 0..self.items.len(), &query)
        };
        self.shown = if self.matched.is_empty() {
            Vec::new()
        } else if query.is_empty() {
            self.matched.iter().take(SHOWN).map(|&(_, i)| i).collect()
        } else {
            let mut scored = self.matched.clone();
            if scored.len() > SHOWN {
                scored.select_nth_unstable(SHOWN);
                scored.truncate(SHOWN);
            }
            // the index keeps equal scores in sessions, commands, actions, machines order.
            scored.sort_unstable();
            scored.into_iter().map(|(_, i)| i).collect()
        };
        self.last = Some(query);
        self.selected = 0;
    }

    fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        let n = self.shown.len().cast_signed();
        self.selected = (self.selected.cast_signed() + delta)
            .rem_euclid(n)
            .cast_unsigned();
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if let Some(&i) = self.shown.get(self.selected) {
            cx.emit(PaletteEvent::Run(self.items[i].target.clone()));
        }
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        self.selected = at;
        self.run(cx);
    }
}

#[cfg(feature = "perf")]
impl Root {
    /// Types `key` into the open palette's query, as a key press does;
    /// an empty key clears it.
    pub(super) fn type_palette(&self, key: &str, window: &mut Window, cx: &mut App) {
        use gpui::EntityInputHandler as _;
        if let State::Open(palette, _) = &self.palette {
            let query = palette.read(cx).query.clone();
            query.update(cx, |editor, cx| {
                if key.is_empty() {
                    editor.set_text("", cx);
                } else {
                    editor.replace_text_in_range(None, key, window, cx);
                }
            });
        }
    }
}

/// The items among `within` that match `query`, with their scores. Any
/// match holds the query's letters in order, so whatever matches a query
/// also matched every query it extends.
fn narrow(items: &[Item], within: impl Iterator<Item = usize>, query: &str) -> Vec<(u32, usize)> {
    within
        .filter_map(|i| score(&items[i].key, query).map(|s| (s, i)))
        .collect()
}

/// How well `key` matches `query`, lower is better: a prefix, then a word
/// start, then anywhere, then the letters in order. `None`: no match.
fn score(key: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    if key.starts_with(query) {
        return Some(0);
    }
    if let Some(at) = key.find(query) {
        let word = key[..at].ends_with([' ', '/', '-', '_', '.']);
        return Some(if word { 1 } else { 2 });
    }
    let mut rest = key.chars();
    query
        .chars()
        .all(|q| q == ' ' || rest.any(|k| k == q))
        .then_some(3)
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.shown.iter().enumerate().map(|(row, &i)| {
            let item = &self.items[i];
            let selected = row == self.selected;
            div()
                .id(("palette-row", row))
                .h(px(32.))
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .rounded_md()
                .when(selected, |r| r.bg(theme::selected()))
                .hover(|r| r.bg(theme::hover()))
                .on_click(cx.listener(move |this, _, _, cx| this.pick(row, cx)))
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .text_xs()
                        .text_color(theme::faint())
                        .child(item.kind),
                )
                .child(div().min_w_0().truncate().child(item.label.clone()))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .max_w(px(220.))
                        .truncate()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(item.detail.clone()),
                )
        });
        let empty = self.shown.is_empty().then(|| {
            div()
                .h(px(32.))
                .px_3()
                .flex()
                .items_center()
                .text_color(theme::muted())
                .child(self.note.clone().unwrap_or_else(|| "No matches".into()))
        });
        let panel = div()
            .id("palette")
            .debug_selector(|| "palette".into())
            .occlude()
            .w(px(560.))
            .max_w_full()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_lg()
            .text_sm()
            .text_color(theme::text())
            .child(
                div()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(theme::border())
                    .font_weight(FontWeight::NORMAL)
                    .child(crate::routines::input(&self.query, 28.)),
            )
            .child(
                div()
                    .p_1p5()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .children(empty),
            );
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(88.))
            .px_4()
            .occlude()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|_, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.emit(PaletteEvent::Close);
                }),
            )
            .child(panel.on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            }))
    }
}

impl Root {
    /// The palette's rows: sessions newest first, then commands, actions
    /// with their keys, and machines.
    pub(super) fn palette_items(&self, cx: &App) -> Vec<Item> {
        let mut items = Vec::new();
        if let Ok(machines) = &self.machines {
            for (machine, s) in super::listing::entries(machines) {
                let title = s.display_title();
                let title = if title.trim().is_empty() {
                    crate::session::short(&s.id).to_string()
                } else {
                    title.to_string()
                };
                let dir = s.cwd.rsplit('/').next().unwrap_or_default();
                let detail = format!("{dir} on {machine} {}", crate::session::short(&s.id));
                let key = (machine.to_string(), s.id.clone());
                items.push(Item::new("Session", title, detail, Target::Session(key)));
            }
        }
        if self.session.is_some() {
            for (name, detail) in crate::commands::catalog() {
                items.push(Item::new(
                    "Command",
                    name.to_string(),
                    detail.to_string(),
                    Target::Command(name),
                ));
            }
        }
        for (name, key, action) in crate::shortcuts::actions(cx) {
            items.push(Item::new(
                "Action",
                name.to_string(),
                key,
                Target::Action(action.into()),
            ));
        }
        if let Ok(machines) = &self.machines {
            for m in machines {
                let state = if m.stale.is_some() || m.sessions.is_err() {
                    "unavailable"
                } else {
                    "machine page"
                };
                items.push(Item::new(
                    "Machine",
                    m.server.machine.clone(),
                    state.into(),
                    Target::Machine(m.server.machine.clone()),
                ));
            }
        }
        items
    }

    /// Opens the palette at the next frame, which has the window it needs.
    pub(super) fn toggle_palette(&mut self, cx: &mut Context<Self>) {
        self.toggle_mode(Mode::Everything, cx);
    }

    /// Cmd-P: the open session's files.
    pub(super) fn toggle_file_picker(&mut self, cx: &mut Context<Self>) {
        if self.session.is_some() || self.palette.is_open() {
            self.toggle_mode(Mode::Files, cx);
        }
    }

    fn toggle_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.palette.is_open() {
            self.palette = State::Closed;
            self.focus_composer(cx);
        } else {
            self.palette = State::Wanted(mode);
            cx.notify();
        }
    }

    /// Asks the open session's server for its files, off the main thread,
    /// and hands them to the palette.
    fn load_files(&self, palette: &Entity<Palette>, cx: &mut Context<Self>) {
        let Some((client, session)) = self
            .session
            .as_ref()
            .map(|view| view.read(cx))
            .map(|view| (view.client(), view.id.clone()))
        else {
            return;
        };
        let palette = palette.downgrade();
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.all_files(&session) })
                .await;
            let items = result
                .map_err(|e| e.to_string())
                .map(|listed| listed.files.into_iter().map(file_item).collect());
            let _ = palette.update(cx, |palette, cx| palette.set_files(items, cx));
        })
        .detach();
    }

    pub(super) fn open_wanted_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Wanted(mode) = self.palette else {
            return;
        };
        let items = match mode {
            Mode::Everything => self.palette_items(cx),
            Mode::Files => Vec::new(),
        };
        let palette = cx.new(|cx| Palette::new(items, mode, window, cx));
        if mode == Mode::Files {
            self.load_files(&palette, cx);
        }
        let events = cx.subscribe_in(&palette, window, Self::palette_event);
        self.palette = State::Open(palette, events);
    }

    fn palette_event(
        &mut self,
        _: &Entity<Palette>,
        event: &PaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette = State::Closed;
        match event {
            PaletteEvent::Close => self.focus_composer(cx),
            PaletteEvent::Run(Target::Session(key)) => {
                if let Some(client) = self.client_for(&key.0) {
                    self.navigate_session(key.0.clone(), key.1.clone(), &client, cx);
                    self.focus_composer(cx);
                }
            }
            PaletteEvent::Run(Target::Command(name)) => {
                if let Some(session) = &self.session {
                    let text = format!("{name} ");
                    session.update(cx, |view, cx| view.prefill(&text, cx));
                }
                self.focus_composer(cx);
            }
            PaletteEvent::Run(Target::Machine(name)) => self.show_machine(name, cx),
            PaletteEvent::Run(Target::File(path)) => {
                if let Some(session) = &self.session {
                    session.update(cx, |view, cx| view.open_workspace_file(path, cx));
                }
            }
            PaletteEvent::Run(Target::Action(action)) => {
                self.focus_composer(cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }
        }
        cx.notify();
    }

    /// The open palette, over everything else.
    pub(super) fn palette_overlay(&self) -> Option<AnyElement> {
        let State::Open(palette, _) = &self.palette else {
            return None;
        };
        let palette = palette.clone();
        Some(
            gpui::deferred(div().absolute().inset_0().child(palette))
                .with_priority(5)
                .into_any_element(),
        )
    }
}

/// A file's row: its name, then the directory it is in.
fn file_item(path: String) -> Item {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let (name, dir) = (name.to_string(), dir.to_string());
    let mut item = Item::new("File", name, dir, Target::File(String::new()));
    // the whole path matches, so `src/main` finds src/main.rs.
    item.key = path.to_lowercase();
    item.target = Target::File(path);
    item
}

#[cfg(test)]
mod tests {
    use super::{Item, Target, file_item, narrow, score};

    #[test]
    fn a_longer_query_matches_what_it_would_match_among_all() {
        let items: Vec<Item> = [
            "fix sidebar order ev-pr-review on mac",
            "Session 1999 with a title long enough",
            "Toggle Changes cmd-shift-c",
            "xps machine page",
            "session 19 elsewhere",
        ]
        .iter()
        .map(|t| {
            Item::new(
                "Session",
                (*t).into(),
                String::new(),
                Target::Machine(String::new()),
            )
        })
        .collect();
        for typed in ["session 1999 trunc", "fso", "s c", "x pa", "zz"] {
            let mut matched = narrow(&items, 0..items.len(), "");
            for end in 1..=typed.len() {
                let query = typed[..end].trim();
                matched = narrow(&items, matched.iter().map(|&(_, i)| i), query);
                assert_eq!(matched, narrow(&items, 0..items.len(), query), "{query:?}");
            }
        }
    }

    #[test]
    fn files_show_their_name_and_match_their_path() {
        let item = file_item("view/crates/ev-view/src/main.rs".into());
        assert_eq!(item.label.as_ref(), "main.rs");
        assert_eq!(item.detail.as_ref(), "view/crates/ev-view/src");
        assert_eq!(score(&item.key, "src/main"), Some(1));
        assert!(matches!(item.target, Target::File(ref p) if p.ends_with("main.rs")));
        let top = file_item("Makefile".into());
        assert_eq!((top.label.as_ref(), top.detail.as_ref()), ("Makefile", ""));
    }

    #[test]
    fn prefixes_beat_words_beat_inner_text_beat_letters() {
        let key = "fix sidebar order ev-pr-review on mac";
        assert_eq!(score(key, "fix"), Some(0));
        assert_eq!(score(key, "side"), Some(1));
        assert_eq!(score(key, "debar"), Some(2));
        assert_eq!(score(key, "fso"), Some(3));
        assert_eq!(score(key, "zzz"), None);
        assert_eq!(score(key, ""), Some(0));
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::*;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[gpui::test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_palette(cx: &mut gpui::TestAppContext) {
        for count in [8, 512, 8192] {
            let items = (0..count)
                .map(|i| {
                    let labels = [
                        "needle beginning",
                        "prefix needle",
                        "prefixneedle",
                        "n_e_e_d_l_e",
                    ];
                    Item::new(
                        "Session",
                        format!("{} {i}", labels[i % 4]),
                        String::new(),
                        Target::Machine(String::new()),
                    )
                })
                .collect();
            let (palette, view_cx) =
                cx.add_window_view(|window, cx| Palette::new(items, Mode::Everything, window, cx));
            palette.update(view_cx, |palette, _| {
                for query in ["", "needle", "absent"] {
                    headless::measure(&format!("viewer.palette.{count}.{query}"), count, || {
                        let timer = Timer::start();
                        palette.filter(black_box(query));
                        black_box(&palette.shown);
                        (timer.stop(), 1)
                    });
                }
            });
        }
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[gpui::test]
    fn selected_matches_preserve_ties_and_query_narrowing(cx: &mut gpui::TestAppContext) {
        let items = (0..64)
            .map(|i| {
                let labels = [
                    "needle beginning",
                    "prefix needle",
                    "prefixneedle",
                    "n_e_e_d_l_e",
                    "界 needle",
                ];
                Item::new(
                    "Session",
                    format!("{} {i}", labels[i % labels.len()]),
                    String::new(),
                    Target::Machine(String::new()),
                )
            })
            .collect();
        let (palette, view_cx) =
            cx.add_window_view(|window, cx| Palette::new(items, Mode::Everything, window, cx));
        palette.update(view_cx, |palette, _| {
            for query in [
                "",
                "n",
                "ne",
                "need",
                "needle",
                "   NEEDLE  ",
                "needle x",
                "absent",
                "界",
                "",
            ] {
                palette.selected = 3;
                palette.filter(query);
                let query = query.trim().to_lowercase();
                let mut expected = narrow(&palette.items, 0..palette.items.len(), &query);
                assert_eq!(palette.matched, expected, "item order for {query:?}");
                expected.sort_unstable();
                expected.truncate(SHOWN);
                assert_eq!(
                    palette.shown,
                    expected
                        .into_iter()
                        .map(|(_, index)| index)
                        .collect::<Vec<_>>(),
                    "rank order for {query:?}"
                );
                assert_eq!(palette.selected, 0);
            }
        });
    }
}
