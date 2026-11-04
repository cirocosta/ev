//! ephemeral literal search, with one coalescing worker per open editor.
use super::FileEditor;
use crate::editor::{Editor, EditorEvent};
use ev_gui::{AppContext, Context, Entity, Focusable, Subscription, Task, Window};
use std::{
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

#[derive(Clone, Copy)]
struct Origin {
    cursor: usize,
    first_line: usize,
    offset: ev_gui::Pixels,
    horizontal: usize,
    horizontal_rest: ev_gui::Pixels,
}

struct Request {
    source: Arc<str>,
    query: String,
    generation: u64,
    revision: u64,
}
struct ResultSet {
    ranges: Vec<Range<usize>>,
    generation: u64,
    revision: u64,
}
struct Worker {
    pending: Arc<Mutex<Option<Request>>>,
    generation: Arc<AtomicU64>,
    wake: mpsc::SyncSender<()>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}
impl Worker {
    fn start() -> (Self, async_channel::Receiver<ResultSet>) {
        let pending = Arc::new(Mutex::new(None::<Request>));
        let generation = Arc::new(AtomicU64::new(0));
        let (wake, receiver) = mpsc::sync_channel(1);
        let (tx, results) = async_channel::bounded(1);
        let work = pending.clone();
        let latest = generation.clone();
        std::thread::spawn(move || {
            while receiver.recv().is_ok() {
                let Some(request) = work.lock().unwrap().take() else {
                    continue;
                };
                let ranges = scan(&request.source, &request.query, || {
                    latest.load(Ordering::Relaxed) != request.generation
                });
                if latest.load(Ordering::Relaxed) == request.generation {
                    let _ = tx.force_send(ResultSet {
                        ranges,
                        generation: request.generation,
                        revision: request.revision,
                    });
                }
            }
        });
        (
            Self {
                pending,
                generation,
                wake,
            },
            results,
        )
    }
}

// bounded slices keep cancellation responsive even for a huge document with no match.
fn scan(source: &str, query: &str, cancelled: impl Fn() -> bool) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    if query.is_empty() || query.contains(['\n', '\r']) {
        return ranges;
    }
    let mut at = 0;
    while at + query.len() <= source.len() {
        if cancelled() {
            return Vec::new();
        }
        let end = ceil_char_boundary(source, (at + 65536).min(source.len()));
        let lookahead =
            ceil_char_boundary(source, end.saturating_add(query.len()).min(source.len()));
        let mut next = end;
        for (found, _) in source[at..lookahead].match_indices(query) {
            let found = at + found;
            if found >= end {
                break;
            }
            ranges.push(found..found + query.len());
            next = next.max(found + query.len());
        }
        at = next;
    }
    ranges
}

fn ceil_char_boundary(source: &str, mut end: usize) -> usize {
    while !source.is_char_boundary(end) {
        end += 1;
    }
    end
}

pub(super) enum Focus {
    Prompt,
    Document,
}

#[derive(Default)]
pub(super) struct Search {
    pub prompt: Option<Entity<Editor>>,
    pub bar: Option<Entity<crate::find::Bar>>,
    pub bar_open: bool,
    bar_subscription: Option<Subscription>,
    subscriptions: Vec<Subscription>,
    origin: Option<Origin>,
    committed: String,
    query: String,
    pub ranges: Vec<Range<usize>>,
    pub active: Option<usize>,
    pub visible: bool,
    source: Option<(u64, Arc<str>)>,
    worker: Option<Worker>,
    task: Option<Task<()>>,
    generation: u64,
    ready: bool,
    jump: Option<(usize, bool)>,
    prompt_steps: i64,
    focus: Option<Focus>,
}

impl Search {
    pub fn status(&self) -> String {
        if self.query.is_empty() || !self.visible {
            return String::new();
        }
        format!("/{}  {}", self.query, self.count())
    }
    pub fn count(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else if !self.ready {
            "searching".into()
        } else if self.ranges.is_empty() {
            "no match".into()
        } else {
            format!("{}/{}", self.active.map_or(0, |i| i + 1), self.ranges.len())
        }
    }
    fn invalidate(&mut self) {
        self.generation += 1;
        if let Some(worker) = &self.worker {
            worker.generation.store(self.generation, Ordering::Relaxed);
        }
        self.ranges.clear();
        self.active = None;
        self.ready = false;
    }
}

impl FileEditor {
    pub fn find_state(&self) -> crate::find::State {
        crate::find::State {
            query: self.search.query.clone(),
            visible: self.search.bar_open || self.search.prompt.is_some(),
        }
    }

    /// Install a mode transfer without borrowing its active match or reveal intent.
    pub fn set_find_state(&mut self, state: crate::find::State, cx: &mut Context<Self>) {
        self.search.prompt_steps = 0;
        self.search.prompt = None;
        self.search.subscriptions.clear();
        self.search.origin = None;
        self.search.focus = None;
        self.search.query = state.query.clone();
        self.search.committed = state.query;
        self.search.bar_open = state.visible;
        self.search.visible = state.visible;
        self.search.jump = None;
        self.ensure_find_bar(cx);
        let query = self.search.query.clone();
        self.search
            .bar
            .as_ref()
            .unwrap()
            .update(cx, |bar, cx| bar.set_query(&query, cx));
        self.request_search(cx);
    }

    pub fn find_is_focused(&self, window: &Window, cx: &ev_gui::App) -> bool {
        self.focus.is_focused(window)
            || self
                .search
                .prompt
                .as_ref()
                .is_some_and(|input| input.focus_handle(cx).is_focused(window))
            || self
                .search
                .bar
                .as_ref()
                .is_some_and(|bar| bar.read(cx).is_focused(window, cx))
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = &self.search.prompt {
            window.focus(&prompt.focus_handle(cx));
            return;
        }
        self.ensure_find_bar(cx);
        self.search.bar_open = true;
        self.search.visible = true;
        self.search.bar.as_ref().unwrap().read(cx).focus(window, cx);
        cx.notify();
    }

    fn ensure_find_bar(&mut self, cx: &mut Context<Self>) {
        if self.search.bar.is_some() {
            return;
        }
        let bar = cx.new(|cx| crate::find::Bar::new("SOURCE", &self.search.query, cx));
        self.search.bar_subscription = Some(cx.subscribe(&bar, |editor, _, event, cx| {
            use crate::find::Event;
            match event {
                Event::Query(query) if *query != editor.search.query => {
                    editor.search.prompt_steps = 0;
                    editor.search.query.clone_from(query);
                    editor.search.committed.clone_from(query);
                    editor.search.jump = Some((editor.cursor(), false));
                    editor.request_search(cx);
                }
                Event::Next | Event::Previous | Event::Commit => {
                    if editor.search.ready {
                        editor.step_search(matches!(event, Event::Previous), cx);
                    } else {
                        editor.queue_search_step(matches!(event, Event::Previous));
                    }
                }
                Event::Document => {
                    editor.search.focus = Some(Focus::Document);
                    cx.notify();
                }
                Event::Close => {
                    editor.search.bar_open = false;
                    editor.search.visible = false;
                    editor.search.jump = None;
                    editor.search.prompt_steps = 0;
                    editor.search.focus = Some(Focus::Document);
                    cx.notify();
                }
                Event::Query(_) => {}
            }
        }));
        self.search.bar = Some(bar);
    }

    pub(super) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.search.focus.take() {
            Some(Focus::Prompt) => {
                if let Some(input) = &self.search.prompt {
                    window.focus(&input.focus_handle(cx));
                }
            }
            Some(Focus::Document) => window.focus(&self.focus),
            None => {}
        }
    }

    pub(super) fn search_command(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.search.prompt.is_some() {
            match key {
                "enter" => self.finish_search(false, cx),
                "escape" => self.finish_search(true, cx),
                _ => {
                    let input = self.search.prompt.clone().unwrap();
                    input.update(cx, |input, cx| {
                        let mut text = input.text().to_owned();
                        text.push_str(key);
                        input.set_text(&text.replace(['\n', '\r'], ""), cx);
                    });
                    self.preview_search(cx);
                }
            }
            return true;
        }
        if self.buffer.insert || !self.buffer.status().is_empty() {
            return false;
        }
        match key {
            "/" => self.begin_search(cx),
            "n" | "N" if !self.search.committed.is_empty() => {
                self.search.visible = true;
                if self.search.ready {
                    self.step_search(key == "N", cx);
                } else {
                    self.queue_search_step(key == "N");
                    self.request_search(cx);
                }
            }
            " " if self.buffer.visual_mode().is_none() => {
                self.search.visible = false;
                cx.notify();
            }
            "escape" if self.search.visible => {
                self.search.visible = false;
                // also run the usual escape reset, including visual selections.
                return false;
            }
            _ => return false,
        }
        true
    }

    fn begin_search(&mut self, cx: &mut Context<Self>) {
        self.search.prompt_steps = 0;
        self.buffer.clear_visual();
        self.search.origin = Some(Origin {
            cursor: self.cursor(),
            first_line: self.first_line,
            offset: self.offset,
            horizontal: self.horizontal,
            horizontal_rest: self.horizontal_rest,
        });
        let input = cx.new(|cx| Editor::new("Search", cx).single_line().find_input());
        self.search.subscriptions = vec![
            cx.observe(&input, |editor, _, cx| editor.preview_search(cx)),
            cx.subscribe(&input, |editor, _, event, cx| match event {
                EditorEvent::Send => editor.finish_search(false, cx),
                EditorEvent::Queue => editor.navigate_prompt(true, cx),
                EditorEvent::Interrupt => editor.finish_search(true, cx),
                _ => {}
            }),
        ];
        self.search.bar_open = false;
        self.search.prompt = Some(input);
        self.search.query.clear();
        self.search.invalidate();
        self.search.visible = true;
        self.search.focus = Some(Focus::Prompt);
        cx.notify();
    }

    fn preview_search(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.search.prompt else {
            return;
        };
        let query = input.read(cx).text().to_owned();
        if self.search.query == query {
            return;
        }
        self.search.query = query;
        self.search.prompt_steps = 0;
        // a failed or empty preview must not keep the preceding query's jump.
        if let Some(origin) = self.search.origin {
            self.restore_search_origin(origin);
        }
        self.search.jump = self
            .search
            .origin
            .as_ref()
            .map(|origin| (origin.cursor, false));
        self.request_search(cx);
    }

    pub(super) fn finish_search(&mut self, cancel: bool, cx: &mut Context<Self>) {
        if self.search.prompt.is_none() {
            return;
        }
        self.preview_search(cx);
        let origin = self.search.origin.take().unwrap();
        self.search.prompt = None;
        self.search.subscriptions.clear();
        self.search.focus = Some(Focus::Document);
        if cancel {
            self.search.prompt_steps = 0;
            self.search.query = self.search.committed.clone();
            self.search.jump = None;
            self.request_search(cx);
            self.restore_search_origin(origin);
        } else {
            if self.search.query.is_empty() {
                self.search.prompt_steps = 0;
                self.search.query = self.search.committed.clone();
                self.search.jump = Some((origin.cursor, false));
                self.request_search(cx);
            }
            self.search.committed = self.search.query.clone();
            self.search.bar_open = true;
            self.ensure_find_bar(cx);
            let query = self.search.query.clone();
            self.search
                .bar
                .as_ref()
                .unwrap()
                .update(cx, |bar, cx| bar.set_query(&query, cx));
        }
        cx.notify();
    }

    pub(super) fn navigate_prompt(&mut self, reverse: bool, cx: &mut Context<Self>) {
        self.preview_search(cx);
        if self.search.query.is_empty() {
            return;
        }
        if self.search.ready {
            self.step_search(reverse, cx);
        } else {
            self.queue_search_step(reverse);
        }
    }

    fn restore_search_origin(&mut self, origin: Origin) {
        self.buffer.cursor = origin.cursor;
        self.selected = origin.cursor..origin.cursor;
        self.first_line = origin.first_line;
        self.offset = origin.offset;
        self.horizontal = origin.horizontal;
        self.horizontal_rest = origin.horizontal_rest;
        self.reveal_pending = false;
    }

    pub(super) fn search_reset(&mut self) {
        if self.search.prompt.take().is_some() {
            self.search.subscriptions.clear();
            self.search.origin = None;
            self.search.query = self.search.committed.clone();
            self.search.focus = Some(Focus::Document);
        }
        self.search.source = None;
        self.search.jump = None;
        self.search.prompt_steps = 0;
        self.search.invalidate();
    }

    pub(super) fn search_document_changed(&mut self, cx: &mut Context<Self>) {
        let revision = self.buffer.revision();
        if !self.search.query.is_empty()
            && self
                .search
                .source
                .as_ref()
                .is_none_or(|(cached, _)| *cached != revision)
        {
            self.search.source = None;
            self.search.jump = None;
            self.search.prompt_steps = 0;
            self.request_search(cx);
        }
    }

    fn request_search(&mut self, cx: &mut Context<Self>) {
        self.search.invalidate();
        if self.search.query.is_empty() {
            cx.notify();
            return;
        }
        if self.search.worker.is_none() {
            let (worker, results) = Worker::start();
            self.search.worker = Some(worker);
            self.search.task = Some(cx.spawn(async move |editor, cx| {
                while let Ok(result) = results.recv().await {
                    if editor
                        .update(cx, |editor, cx| editor.accept_search(result, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        let revision = self.buffer.revision();
        if self
            .search
            .source
            .as_ref()
            .is_none_or(|(cached, _)| *cached != revision)
        {
            self.search.source = Some((revision, Arc::from(self.text())));
        }
        let request = Request {
            source: self.search.source.as_ref().unwrap().1.clone(),
            query: self.search.query.clone(),
            generation: self.search.generation,
            revision,
        };
        let worker = self.search.worker.as_ref().unwrap();
        worker
            .generation
            .store(self.search.generation, Ordering::Relaxed);
        *worker.pending.lock().unwrap() = Some(request);
        let _ = worker.wake.try_send(());
        cx.notify();
    }

    fn accept_search(&mut self, result: ResultSet, cx: &mut Context<Self>) {
        if result.generation != self.search.generation || result.revision != self.buffer.revision()
        {
            return;
        }
        self.search.ranges = result.ranges;
        self.search.ready = true;
        if let Some((origin, reverse)) = self.search.jump.take() {
            let index = if reverse {
                let at = self
                    .search
                    .ranges
                    .partition_point(|range| range.start < origin);
                if at == 0 {
                    self.search.ranges.len().saturating_sub(1)
                } else {
                    at - 1
                }
            } else {
                self.search
                    .ranges
                    .partition_point(|range| range.start <= origin)
            };
            self.jump_search(index, cx);
        } else {
            self.search.active = self
                .search
                .ranges
                .iter()
                .position(|range| range.start == self.cursor());
        }
        let steps = std::mem::take(&mut self.search.prompt_steps);
        if steps != 0 && !self.search.ranges.is_empty() {
            let remaining = if self.search.active.is_none() {
                self.step_search(steps < 0, cx);
                steps - steps.signum()
            } else {
                steps
            };
            let count = self.search.ranges.len();
            let offset = usize::try_from(
                u128::from(remaining.unsigned_abs()) % u128::try_from(count).unwrap(),
            )
            .unwrap();
            let active = self.search.active.unwrap();
            let index = if remaining < 0 {
                (active + count - offset) % count
            } else {
                (active + offset) % count
            };
            self.jump_search(index, cx);
        }
        cx.notify();
    }

    fn queue_search_step(&mut self, reverse: bool) {
        if self.search.jump.is_none() {
            self.search.jump = Some((self.cursor(), reverse));
        } else {
            self.search.prompt_steps =
                self.search
                    .prompt_steps
                    .saturating_add(if reverse { -1 } else { 1 });
        }
    }

    fn step_search(&mut self, reverse: bool, cx: &mut Context<Self>) {
        let ranges = &self.search.ranges;
        if ranges.is_empty() {
            cx.notify();
            return;
        }
        let index = if let Some(active) = self.search.active.filter(|index| {
            let target = ranges[*index].start;
            self.search_cursor(target) == self.cursor()
        }) {
            if reverse {
                (active + ranges.len() - 1) % ranges.len()
            } else {
                active + 1
            }
        } else if reverse {
            let at = ranges.partition_point(|range| range.start < self.cursor());
            if at == 0 { ranges.len() - 1 } else { at - 1 }
        } else {
            ranges.partition_point(|range| range.start <= self.cursor())
        };
        self.jump_search(index, cx);
    }

    fn jump_search(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.search.ranges.is_empty() {
            return;
        }
        let index = index % self.search.ranges.len();
        self.search.active = Some(index);
        let at = self.search_cursor(self.search.ranges[index].start);
        self.move_to(at, cx);
    }

    fn search_cursor(&self, at: usize) -> usize {
        let text = self.text();
        let mut cursor = unicode_segmentation::GraphemeCursor::new(at, text.len(), true);
        if cursor.is_boundary(text, 0).unwrap_or(false) {
            at
        } else {
            cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
        }
    }
}

impl FileEditor {
    pub(super) fn search_quads(&self, shaped: &super::Shaped) -> Vec<ev_gui::PaintQuad> {
        use ev_gui::{Bounds, Hsla, fill, point, px, size};
        let mut quads = Vec::new();
        if !self.search.visible {
            return quads;
        }
        let tint = ev_gui::rgb(if crate::theme::is_dark() {
            0x00e6_b450
        } else {
            0x0099_6000
        });
        for line in &shaped.lines {
            let Some(&(first, _)) = line.map.first() else {
                continue;
            };
            let Some(&(last, _)) = line.map.last() else {
                continue;
            };
            let ranges = &self.search.ranges;
            let start = ranges.partition_point(|range| range.end <= line.start + first);
            for (index, range) in ranges
                .iter()
                .enumerate()
                .skip(start)
                .take_while(|(_, range)| range.start < line.start + last)
            {
                // expand partial-cluster matches to the complete painted graphemes.
                let Some((left, right)) = mapped_range(&line.map, line.start, range) else {
                    continue;
                };
                let layout = &line.layout.unwrapped_layout;
                let x = layout.x_for_index(left).max(px(0.));
                let right = layout.x_for_index(right).min(shaped.bounds.size.width);
                if right <= x {
                    continue;
                }
                let origin = shaped.bounds.origin + point(x, line.top);
                let bounds = Bounds::new(origin, size(right - x, shaped.line_height));
                let active = self.search.active == Some(index);
                quads.push(fill(
                    bounds,
                    Hsla::from(tint).opacity(if active { 0.36 } else { 0.17 }),
                ));
                if active {
                    let color = Hsla::from(tint).opacity(0.8);
                    for edge in [
                        Bounds::new(origin, size(bounds.size.width, px(1.))),
                        Bounds::new(
                            origin + point(px(0.), bounds.size.height - px(1.)),
                            size(bounds.size.width, px(1.)),
                        ),
                        Bounds::new(origin, size(px(1.), bounds.size.height)),
                        Bounds::new(
                            origin + point(bounds.size.width - px(1.), px(0.)),
                            size(px(1.), bounds.size.height),
                        ),
                    ] {
                        quads.push(fill(edge, color));
                    }
                }
            }
        }
        quads
    }
}

fn mapped_range(
    map: &[(usize, usize)],
    start: usize,
    range: &Range<usize>,
) -> Option<(usize, usize)> {
    let first = map
        .partition_point(|(source, _)| start + source <= range.start)
        .saturating_sub(1);
    let last = map
        .partition_point(|(source, _)| start + source < range.end)
        .min(map.len().saturating_sub(1));
    let left = map.get(first)?.1;
    let right = map.get(last)?.1;
    (right > left).then_some((left, right))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[ev_gui::test]
    fn stale_results_cannot_jump_after_cancel_edit_or_replace(cx: &mut ev_gui::TestAppContext) {
        use ev_gui::AppContext as _;
        let editor = cx.new(|cx| FileEditor::new("one one".into(), 1, cx));
        editor.update(cx, |editor, cx| {
            editor.begin_search(cx);
            let generation = editor.search.generation;
            editor.finish_search(true, cx);
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7],
                    generation,
                    revision: 0,
                },
                cx,
            );
            assert_eq!(editor.cursor(), 0);
            assert_eq!(editor.search.ranges, Vec::<Range<usize>>::new());
            editor.search.query = "one".into();
            editor.request_search(cx);
            let generation = editor.search.generation;
            editor.buffer.enter();
            editor.buffer.splice(0..0, "x");
            editor.search_document_changed(cx);
            assert_eq!(editor.search.ranges, Vec::<Range<usize>>::new());
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7],
                    generation,
                    revision: 0,
                },
                cx,
            );
            assert_eq!(editor.search.ranges, Vec::<Range<usize>>::new());
            let generation = editor.search.generation;
            editor.replace("new one".into(), 1, cx);
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7],
                    generation,
                    revision: 0,
                },
                cx,
            );
            assert_eq!(editor.search.ranges, Vec::<Range<usize>>::new());
            assert_eq!(editor.cursor(), 0);
        });
    }

    #[ev_gui::test]
    fn bar_pending_query_navigation_keeps_all_moves(cx: &mut ev_gui::TestAppContext) {
        let editor = cx.new(|cx| FileEditor::new("hit hit hit hit".into(), 1, cx));
        editor.update(cx, FileEditor::ensure_find_bar);
        let bar = editor.read_with(cx, |editor, _| editor.search.bar.clone().unwrap());
        bar.update(cx, |_, cx| {
            cx.emit(crate::find::Event::Query("hit".into()));
            cx.emit(crate::find::Event::Next);
            cx.emit(crate::find::Event::Next);
        });
        editor.update(cx, |editor, cx| {
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7, 8..11, 12..15],
                    generation: editor.search.generation,
                    revision: editor.buffer.revision(),
                },
                cx,
            );
            assert_eq!(editor.cursor(), 12);
        });
    }

    #[ev_gui::test]
    fn bar_pending_opposite_moves_and_close(cx: &mut ev_gui::TestAppContext) {
        for (query_event, close, expected) in [(true, false, 4), (false, false, 0), (true, true, 2)]
        {
            let editor = cx.new(|cx| FileEditor::new("hit hit hit".into(), 1, cx));
            editor.update(cx, |editor, cx| {
                editor.buffer.cursor = 2;
                editor.selected = 2..2;
                editor.ensure_find_bar(cx);
                if !query_event {
                    editor.search.query = "hit".into();
                    editor.request_search(cx);
                }
            });
            let bar = editor.read_with(cx, |editor, _| editor.search.bar.clone().unwrap());
            bar.update(cx, |_, cx| {
                if query_event {
                    cx.emit(crate::find::Event::Query("hit".into()));
                }
                cx.emit(crate::find::Event::Next);
                cx.emit(crate::find::Event::Previous);
                if close {
                    cx.emit(crate::find::Event::Close);
                }
            });
            editor.update(cx, |editor, cx| {
                editor.accept_search(
                    ResultSet {
                        ranges: vec![0..3, 4..7, 8..11],
                        generation: editor.search.generation,
                        revision: editor.buffer.revision(),
                    },
                    cx,
                );
                assert_eq!(editor.cursor(), expected);
            });
        }
    }

    #[ev_gui::test]
    fn prompt_steps_wait_for_inflight_results(cx: &mut ev_gui::TestAppContext) {
        let editor = cx.new(|cx| FileEditor::new("hit hit hit".into(), 1, cx));
        editor.update(cx, |editor, cx| {
            editor.begin_search(cx);
            let input = editor.search.prompt.clone().unwrap();
            input.update(cx, |input, cx| input.set_text("hit", cx));
            editor.preview_search(cx);
            editor.navigate_prompt(true, cx);
            editor.finish_search(false, cx);
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7, 8..11],
                    generation: editor.search.generation,
                    revision: editor.buffer.revision(),
                },
                cx,
            );
            assert_eq!(editor.cursor(), 0);
            assert_eq!(editor.search.prompt_steps, 0);
        });
    }

    #[ev_gui::test]
    fn empty_prompt_navigation_does_not_leak_to_committed_query(cx: &mut ev_gui::TestAppContext) {
        let editor = cx.new(|cx| FileEditor::new("hit hit hit".into(), 1, cx));
        editor.update(cx, |editor, cx| {
            editor.search.committed = "hit".into();
            editor.begin_search(cx);
            editor.navigate_prompt(false, cx);
            editor.finish_search(false, cx);
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7, 8..11],
                    generation: editor.search.generation,
                    revision: editor.buffer.revision(),
                },
                cx,
            );
            assert_eq!(editor.cursor(), 4);
        });
    }

    #[ev_gui::test]
    fn closing_bar_discards_pending_prompt_navigation(cx: &mut ev_gui::TestAppContext) {
        let editor = cx.new(|cx| FileEditor::new("hit hit hit".into(), 1, cx));
        editor.update(cx, |editor, cx| {
            editor.begin_search(cx);
            let input = editor.search.prompt.clone().unwrap();
            input.update(cx, |input, cx| input.set_text("hit", cx));
            editor.preview_search(cx);
            editor.navigate_prompt(false, cx);
            editor.finish_search(false, cx);
            let bar = editor.search.bar.clone().unwrap();
            bar.update(cx, |_, cx| cx.emit(crate::find::Event::Close));
        });
        editor.update(cx, |editor, cx| {
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7, 8..11],
                    generation: editor.search.generation,
                    revision: editor.buffer.revision(),
                },
                cx,
            );
            assert_eq!(editor.cursor(), 0);
        });
    }

    #[ev_gui::test]
    fn many_pending_prompt_moves_are_bounded(cx: &mut ev_gui::TestAppContext) {
        let editor = cx.new(|cx| FileEditor::new("hit hit hit".into(), 1, cx));
        editor.update(cx, |editor, cx| {
            editor.begin_search(cx);
            let input = editor.search.prompt.clone().unwrap();
            input.update(cx, |input, cx| input.set_text("hit", cx));
            editor.preview_search(cx);
            for _ in 0..100_000 {
                editor.navigate_prompt(false, cx);
            }
            for _ in 0..99_999 {
                editor.navigate_prompt(true, cx);
            }
            assert!(std::mem::size_of_val(&editor.search.prompt_steps) <= 8);
            editor.accept_search(
                ResultSet {
                    ranges: vec![0..3, 4..7, 8..11],
                    generation: editor.search.generation,
                    revision: editor.buffer.revision(),
                },
                cx,
            );
            assert_eq!(editor.cursor(), 8);
        });
    }

    #[test]
    fn mapped_matches_cover_clusters_tabs_and_clip_both_edges() {
        let (_, map) = super::super::display_segment("a\t😀e\u{301}z", 0);
        assert_eq!(mapped_range(&map, 0, &(1..2)), Some((1, 4)));
        assert_eq!(mapped_range(&map, 0, &(7..9)), Some((8, 11)));
        let (_, clipped) = super::super::display_segment("a\t😀e\u{301}z", 2);
        assert_eq!(mapped_range(&clipped, 0, &(0..6)), Some((0, 4)));
        assert_eq!(mapped_range(&clipped, 0, &(0..2)), None);
        assert_eq!(mapped_range(&clipped, 0, &(7..100)), Some((4, 8)));
    }

    #[test]
    fn literal_case_sensitive_non_overlapping_and_cancelled() {
        assert_eq!(scan("aaaa Aa", "aa", || false), vec![0..2, 2..4]);
        assert_eq!(scan("hello", "", || false), Vec::<Range<usize>>::new());
        assert_eq!(scan("hello", "h\ne", || false), Vec::<Range<usize>>::new());
        assert_eq!(scan("hello", "h", || true), Vec::<Range<usize>>::new());
        assert_eq!(scan("é e\u{301}", "\u{301}", || false), vec![4..6]);
    }

    #[test]
    fn chunk_edges_match_the_standard_literal_search() {
        for padding in [65_533, 65_534, 65_535, 65_536, 65_537] {
            let source = format!(
                "{}😀needleé{}needle",
                "x".repeat(padding),
                "é".repeat(65_536)
            );
            for query in ["needle", "😀needleé", "é", "éneedle", "absent"] {
                let expected: Vec<_> = source
                    .match_indices(query)
                    .map(|(at, matched)| at..at + matched.len())
                    .collect();
                assert_eq!(
                    scan(&source, query, || false),
                    expected,
                    "{padding}: {query}"
                );
            }
        }
        let calls = std::cell::Cell::new(0);
        let result = scan(&"x".repeat(1 << 20), "absent", || {
            calls.set(calls.get() + 1);
            calls.get() == 2
        });
        assert_eq!(result, Vec::<Range<usize>>::new());
        assert_eq!(calls.get(), 2);
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::*;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_editor_search() {
        for (name, source, query) in [
            ("small", "hello needle end".to_owned(), "needle"),
            ("dense", "x needle ".repeat(1 << 16), "needle"),
            ("absent", "x needle ".repeat(1 << 16), "absent"),
            ("unicode", "é😀needle🇺🇸 ".repeat(1 << 14), "😀needle"),
        ] {
            headless::measure(&format!("editor.search.{name}"), source.len(), || {
                let timer = Timer::start();
                black_box(scan(black_box(&source), black_box(query), || false));
                (timer.stop(), 1)
            });
        }
    }
}
