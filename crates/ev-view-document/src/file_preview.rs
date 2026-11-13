//! Immutable, bounded Markdown preview of the current file draft.

use std::{collections::HashSet, rc::Rc};

use ev_gui::{
    App, Context, FocusHandle, ListAlignment, ListState, Task, Window, div, list, prelude::*, px,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};

use crate::{
    markdown::{self, Block, Diagrams, document},
    selection, theme,
};

mod anchors;
mod find;
mod limits;
mod modal;
#[cfg(feature = "perf")]
pub mod perf;
mod prepared;
mod resources;
mod syntax;
mod web;
pub use limits::Limits;
pub use resources::Origin;
#[cfg(test)]
mod tests;

pub struct FilePreview {
    blocks: Vec<Block>,
    anchors: std::collections::HashMap<String, usize>,
    fragment: markdown::Fragment,
    find: find::Find,
    table_namespace: u64,
    find_document_focus: bool,
    highlights: Rc<syntax::Highlights>,
    status: Option<String>,
    list: ListState,
    focus: FocusHandle,
    selection: Option<selection::Selection>,
    modal_focus: FocusHandle,
    expanded: Option<u64>,
    width: Option<f32>,
    sources: Rc<HashSet<u64>>,
    parsing: Option<Task<()>>,
    images:
        Rc<std::collections::HashMap<String, Result<std::sync::Arc<ev_gui::RenderImage>, String>>>,
    loading: Option<Task<()>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// What a diagram's Source switch and a click on it do, made once:
    /// every frame of a scroll handed them out.
    toggle: markdown::Toggle,
    expand: markdown::Toggle,
}

impl FilePreview {
    #[cfg(any(test, feature = "perf"))]
    pub fn new(content: String, cx: &mut Context<Self>) -> Self {
        Self::with_origin(content, None, || Ok(Limits::default()), cx)
    }

    pub fn with_origin(
        content: String,
        origin: Option<Origin>,
        load_limits: impl FnOnce() -> Result<Limits, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let parsing = cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_executor()
                .spawn(async move { prepare_with_limits(&content, load_limits()?) })
                .await;
            let _ = this.update(cx, |preview, cx| {
                match parsed {
                    Ok(blocks) => {
                        let highlights = Rc::make_mut(&mut preview.highlights);
                        preview.blocks = blocks
                            .into_iter()
                            .map(|block| block.restore(highlights))
                            .collect();
                        preview.anchors = anchors::index(&preview.blocks);
                        preview.status = preview
                            .blocks
                            .is_empty()
                            .then(|| "Empty Markdown document".into());
                        preview.list.reset(preview.blocks.len());
                        preview.rebuild_find(cx);
                        preview.load_images(origin, cx);
                    }
                    Err(reason) => {
                        preview.status = Some(format!("Preview unavailable: {reason}. Use Edit."));
                    }
                }
                preview.parsing = None;
                cx.notify();
            });
        });
        Self {
            blocks: Vec::new(),
            anchors: std::collections::HashMap::new(),
            fragment: Self::fragment(cx),
            find: find::Find::default(),
            table_namespace: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
            find_document_focus: false,
            highlights: Rc::default(),
            status: Some("Preparing preview...".into()),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            focus: cx.focus_handle(),
            selection: None,
            modal_focus: cx.focus_handle(),
            expanded: None,
            width: None,
            sources: Rc::default(),
            parsing: Some(parsing),
            images: Rc::default(),
            loading: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            toggle: Self::toggle(cx),
            expand: Self::expand(cx),
        }
    }

    fn fragment(cx: &mut Context<Self>) -> markdown::Fragment {
        let me = cx.weak_entity();
        Rc::new(move |url, window, cx| {
            let _ = me.update(cx, |preview, cx| {
                let Some(slug) = anchors::decode(url) else {
                    return;
                };
                let row = if slug.is_empty() {
                    Some(0)
                } else {
                    preview.anchors.get(&slug).copied()
                };
                let Some(row) = row.filter(|row| *row < preview.blocks.len()) else {
                    return;
                };
                preview.cancel_find_reveal();
                preview.list.scroll_to(ev_gui::ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                });
                preview.focus(window, cx);
                cx.notify();
            });
        })
    }

    fn toggle(cx: &mut Context<Self>) -> markdown::Toggle {
        let me = cx.weak_entity();
        Rc::new(move |hash, _: &mut Window, cx: &mut App| {
            let _ = me.update(cx, |preview, cx| {
                let sources = Rc::make_mut(&mut preview.sources);
                if !sources.remove(&hash) {
                    sources.insert(hash);
                }
                // a source toggle can change a row's measured height.
                preview.invalidate_measurements();
                preview.rebuild_find(cx);
                cx.notify();
            });
        })
    }

    fn expand(cx: &mut Context<Self>) -> markdown::Toggle {
        let me = cx.weak_entity();
        Rc::new(move |hash, window: &mut Window, cx: &mut App| {
            let _ = me.update(cx, |preview, cx| {
                preview.expanded = Some(hash);
                window.focus(&preview.modal_focus);
                cx.notify();
            });
        })
    }

    fn load_images(&mut self, origin: Option<Origin>, cx: &mut Context<Self>) {
        let sources = resources::sources(&self.blocks);
        for source in sources.iter().skip(resources::MAX_IMAGES) {
            Rc::make_mut(&mut self.images)
                .insert(source.clone(), Err("More than 8 preview images".into()));
        }
        self.rebuild_find(cx);
        let cancel = self.cancel.clone();
        self.loading = Some(cx.spawn(async move |this, cx| {
            let mut total = 0;
            for source in sources.into_iter().take(resources::MAX_IMAGES) {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let worker_source = source.clone();
                let origin = origin.clone();
                let cancelled = cancel.clone();
                let (image, bytes) = cx
                    .background_executor()
                    .spawn(async move {
                        let image = if total >= resources::MAX_TOTAL {
                            Err("Preview image byte limit exceeded".into())
                        } else {
                            resources::load(&worker_source, origin.as_ref(), &cancelled, &mut total)
                        };
                        (image, total)
                    })
                    .await;
                total = bytes;
                if this
                    .update(cx, |preview, cx| {
                        preview.install_image(source, image, cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn install_image(
        &mut self,
        source: String,
        image: Result<std::sync::Arc<ev_gui::RenderImage>, String>,
        cx: &mut Context<Self>,
    ) {
        Rc::make_mut(&mut self.images).insert(source, image);
        self.rebuild_find(cx);
        self.invalidate_measurements();
    }

    fn invalidate_measurements(&self) {
        let anchor = self.list.logical_scroll_top();
        self.list.reset(self.blocks.len());
        self.list.scroll_to(anchor);
    }

    /// whether the ordinary document viewport, not a modal or child control, owns focus.
    pub fn is_focused(&self, window: &Window) -> bool {
        self.expanded.is_none()
            && (self.focus.is_focused(window)
                || self
                    .selection
                    .as_ref()
                    .is_some_and(|selection| selection.is_focused(window)))
    }

    pub fn focus(&self, window: &mut Window, _: &App) {
        window.focus(&self.focus);
    }
}

impl Render for FilePreview {
    #[allow(clippy::too_many_lines)] // keeps preview layout and its input handlers together.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.find_document_focus) {
            window.focus(&self.focus);
        }
        self.prepare_find_reveal(cx);
        let mut diagrams =
            Diagrams::new(self.sources.clone(), Some(self.toggle.clone())).grouped(&[&self.blocks]);
        diagrams.document = true;
        diagrams.preview_namespace = Some(self.table_namespace);
        diagrams.highlights = Some(self.highlights.clone());
        diagrams.images = Some(self.images.clone());
        diagrams.expand = Some(self.expand.clone());
        diagrams.fragment = Some(self.fragment.clone());
        let me = cx.entity().downgrade();
        let state = self.list.clone();
        let search = Some(self.find_decoration());
        let body = selection::scope_as_search("text-selection".into(), search, |selection| {
            // stable leaf indexes for search: every block's texts, refilled per drawn row.
            selection.reserve_shared(self.find.texts.clone());
            self.selection = Some(selection.clone());
            let diagrams = diagrams.selectable(selection.clone());
            list(state, move |index, _, cx| {
                me.update(cx, |preview, _| {
                    let block = &preview.blocks[index];
                    let mut diagrams = diagrams.clone();
                    diagrams.preview_width =
                        Some(preview.width.map_or(document::measure(block), |width| {
                            document::width(width, block)
                        }));
                    let leaves = preview.find.blocks.get(index).cloned().unwrap_or(0..0);
                    selection.refill(leaves, || {
                        div()
                            .w_full()
                            .flex()
                            .justify_center()
                            .px(px(document::GUTTER))
                            .pt(px(document::space_before(
                                block,
                                index.checked_sub(1).map(|i| &preview.blocks[i]),
                            )))
                            .pb(px(if index + 1 == preview.blocks.len() {
                                document::BOTTOM
                            } else {
                                0.
                            }))
                            .child(
                                div()
                                    .debug_selector(move || format!("preview-block-{index}"))
                                    .w_full()
                                    .min_w_0()
                                    .max_w(px(document::measure(block)))
                                    .line_height(ev_gui::relative(document::LINE_HEIGHT))
                                    .child(markdown::render_block(block, &diagrams)),
                            )
                            .into_any_element()
                    })
                })
                .unwrap_or_else(|_| div().into_any_element())
            })
            .size_full()
            .into_any_element()
        });
        let measured = cx.entity().downgrade();
        let measured_width = self.width;
        let measure = ev_gui::canvas(
            |_, _, _| {},
            move |bounds, (), _, cx| {
                let width = f32::from(bounds.size.width);
                if measured_width.is_some_and(|previous| (previous - width).abs() <= 0.5) {
                    return;
                }
                let measured = measured.clone();
                cx.defer(move |cx| {
                    let _ = measured.update(cx, |preview, cx| {
                        if preview
                            .width
                            .is_none_or(|previous| (previous - width).abs() > 0.5)
                        {
                            preview.width = Some(width);
                            preview.invalidate_measurements();
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .size_full();
        div()
            .id("file-preview")
            .relative()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::find_key))
            .capture_scroll_wheel(cx.listener(|preview, _: &ev_gui::ScrollWheelEvent, _, _| {
                preview.cancel_find_reveal();
            }))
            .child(measure)
            .size_full()
            .min_h_0()
            .track_focus(&self.focus)
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_size(px(document::TEXT))
            .children(
                self.status
                    .as_ref()
                    .map(|status| div().p_4().text_color(theme::muted()).child(status.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .children(self.status.is_none().then_some(body)),
            )
            .child(if self.find.state.visible {
                let bar = self.find.bar.clone().unwrap();
                bar.update(cx, |bar, cx| bar.set_count(self.find_count(), cx));
                bar.into_any_element()
            } else {
                let me = cx.weak_entity();
                ev_view_editor::find::launcher(move |window, cx| {
                    let _ = me.update(cx, |preview, cx| preview.open_find(window, cx));
                })
                .into_any_element()
            })
            .children(self.modal(window, cx))
    }
}

const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 4000;
const MAX_DEPTH: usize = 32;

#[cfg(any(test, feature = "perf"))]
fn prepare(source: &str) -> Result<Vec<prepared::Prepared>, String> {
    prepare_with_limits(source, Limits::default())
}

fn prepare_with_limits(source: &str, limits: Limits) -> Result<Vec<prepared::Prepared>, String> {
    preflight(source, limits)?;
    let blocks = markdown::parse_document_with_limits(source, limits);
    blocks
        .iter()
        .try_for_each(|block| complexity(block, 0).map(|_| ()))?;
    Ok(blocks.into_iter().map(prepared::Prepared::take).collect())
}

/// Reject pathological indentation and quote chains before invoking the parser.
fn preflight(source: &str, limits: Limits) -> Result<(), String> {
    if source.len() > MAX_BYTES {
        return Err("document exceeds 256 KiB".into());
    }
    if source.lines().count() > MAX_LINES {
        return Err("document exceeds 4000 lines".into());
    }
    let body = markdown::frontmatter::split(source).map_or(source, |(_, body)| body);
    for line in body.lines() {
        let prefix = line.chars().take_while(|c| c.is_whitespace() || *c == '>');
        let mut indent = 0;
        let mut quotes = 0;
        for c in prefix {
            if c == '>' {
                quotes += 1;
            } else {
                indent += if c == '\t' { 4 } else { 1 };
            }
        }
        if quotes > MAX_DEPTH || indent > MAX_DEPTH * 2 {
            return Err("nesting exceeds preview limits".into());
        }
    }
    event_limits(body, limits)
}

/// Count parser events before the shared builder can parse a Mermaid fence.
fn event_limits(source: &str, limits: Limits) -> Result<(), String> {
    let mut depth = 0;
    let mut diagrams = 0;
    for event in Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    ) {
        match event {
            Event::Start(tag) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err("nesting exceeds 32 levels".into());
                }
                if let Tag::CodeBlock(CodeBlockKind::Fenced(info)) = tag {
                    let mermaid = info
                        .split_whitespace()
                        .next()
                        .is_some_and(|s| s.eq_ignore_ascii_case("mermaid"));
                    if mermaid {
                        diagrams += 1;
                        if diagrams > limits.max_mermaid_diagrams {
                            return Err(format!(
                                "more than {} Mermaid diagram{}",
                                limits.max_mermaid_diagrams,
                                if limits.max_mermaid_diagrams == 1 {
                                    ""
                                } else {
                                    "s"
                                }
                            ));
                        }
                    }
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

/// Each virtualized row must itself remain cheap to draw.
fn complexity(block: &Block, depth: usize) -> Result<usize, &'static str> {
    if depth > MAX_DEPTH {
        return Err("nesting exceeds 32 levels");
    }
    let size = match block {
        // YAML and its source excerpt have independent parser and row budgets.
        Block::Frontmatter(_) => 0,
        // allow larger diagrams, but keep enclosing quotes and lists bounded.
        Block::Diagram { source, .. } => document::diagram_source(source).len(),
        Block::List { items, .. } => {
            if items.len() > 128 {
                return Err("list exceeds 128 items");
            }
            items.iter().flatten().try_fold(0, |size, block| {
                complexity(block, depth + 1).map(|next| size + next)
            })? + items.len()
        }
        Block::Quote(blocks) => blocks.iter().try_fold(0, |size, block| {
            complexity(block, depth + 1).map(|next| size + next)
        })?,
        Block::Table { head, rows, .. } => {
            if rows.len() > 128 || head.len() > 16 {
                return Err("table exceeds 128 rows or 16 columns");
            }
            head.iter()
                .chain(rows.iter().flatten())
                .map(|cell| cell.text.len() + cell.spans.len() * 16)
                .sum()
        }
        Block::Paragraph(text) | Block::Heading(_, text) => text.text.len() + text.spans.len() * 16,
        Block::Code { text, .. } => text.len(),
        Block::Svg { source, .. } => source.len(),
        Block::Image { source, alt, .. } => source.len() + alt.len(),
        Block::Rule => 1,
    };
    if size > 16 * 1024 {
        return Err("a Markdown block exceeds preview complexity limits");
    }
    Ok(size)
}

impl Drop for FilePreview {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
