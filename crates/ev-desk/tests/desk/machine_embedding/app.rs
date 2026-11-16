//! one real build; stage Save until final committed geometry is available.

use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Duration;

use ev_desk::{
    chrome::{
        memory::{self, Panel, Place, Send, Ticket},
        page_shell,
    },
    icons::{Icons, Mark},
    theme::Styles,
};
use ev_draw::{
    frame::Slot,
    geom::{Point, Rect},
};
use ev_host::{Event, Key, KeyState};
use ev_live::{Hub, MemoryConnection, MemoryDone, MemoryRow, MemoryScope, Suggestion};
use ev_ui::{
    App, EventCx, FlowAnchor, FrameRequest, Id, LogicalFlow, LogicalLayoutCx, PaintCx, Role,
    Sizing, Style, Ui, inline_budget,
};

use super::support::{Descriptor, Page, RenderResources, WakeHandle};

pub const ROOT: Id = Id::new("embedding");
pub const TITLE: Id = Id::new("title");
pub const A: Id = Id::new("inventory-a");
pub const MEMORY: Id = Id::new("fixed-memory");
pub const COMMAND: Id = Id::new("command");
pub const B: Id = Id::new("inventory-b");
pub const FOOTER: Id = Id::new("footer");

#[derive(Clone)]
pub struct Context {
    built: u64,
    rows: Arc<[MemoryRow]>,
    suggestions: Arc<[Suggestion]>,
    connection: Option<Arc<MemoryConnection>>,
    epoch: u64,
    scope: Option<MemoryScope>,
}
impl Context {
    fn capture(panel: &Panel, epoch: u64) -> Self {
        let snap = panel.snap();
        Self {
            built: snap.built,
            rows: snap.rows.clone(),
            suggestions: snap.suggestions.clone(),
            connection: snap.connection.clone(),
            epoch,
            scope: panel.watch().map(|w| w.scope().clone()),
        }
    }
    fn current(&self, panel: &Panel, epoch: u64) -> bool {
        let snap = panel.snap();
        self.epoch == epoch
            && !panel.stale()
            && self.scope.as_ref() == panel.watch().map(ev_live::MemoryListWatch::scope)
            && self.built == snap.built
            && Arc::ptr_eq(&self.rows, &snap.rows)
            && Arc::ptr_eq(&self.suggestions, &snap.suggestions)
            && self
                .connection
                .as_ref()
                .zip(snap.connection.as_ref())
                .is_some_and(|(old, new)| old.same_route(new))
            && self
                .connection
                .as_ref()
                .zip(
                    panel
                        .watch()
                        .and_then(ev_live::MemoryListWatch::connection)
                        .and_then(Result::ok)
                        .as_ref(),
                )
                .is_some_and(|(old, new)| old.same_route(new))
    }
}

#[derive(Clone)]
pub struct Presented {
    pub field: Id,
    pub point: Point,
    context: Context,
    id: Arc<str>,
    generation: u64,
}
struct Staged {
    previous: Option<Presented>,
    trigger: Option<Id>,
    revision: u64,
    send: Send,
}
pub enum Anchor {
    Block(FlowAnchor),
    Row {
        inventory: usize,
        row: u64,
        within: f32,
        y: f32,
    },
    Field {
        id: Id,
        within: f32,
        y: f32,
    },
}
struct CommandView {
    clip: Rect,
    tag: Option<Descriptor>,
    geometry: usize,
    maximum: [f32; 2],
}
pub struct Proof {
    pub page: Option<Page>,
    pub wake: WakeHandle,
    pub resources: RenderResources,
    pub descriptor: Descriptor,
    pub flow: LogicalFlow,
    pub anchor: Anchor,
    pub panel: Panel,
    pub hub: Hub,
    pub scope: MemoryScope,
    pub epoch: u64,
    pub presented: Option<Presented>,
    pub focus: Option<Id>,
    pub notice: Option<&'static str>,
    pub builds: usize,
    pub work_passes: usize,
    pub inline: u64,
    pub budget: Duration,
    pub placed: [bool; 2],
    pub needs_frame: [bool; 2],
    pub memory_clip: Option<Rect>,
    pub root: Id,
    pub memory: Id,
    pub command: Id,
    pub command_h: Id,
    pub command_v: Id,
    pub command_content: Id,
    pub command_offset: [f32; 2],
    pub command_drawn: bool,
    pub probes: (u64, u64),
    pub width: f32,
    pub title_height: f32,
    pub sent: usize,
    pub bump_at_paint: bool,
    command_view: Option<CommandView>,
    command_request: Option<[f32; 2]>,
    command_measured: Option<Descriptor>,
    command_geometry: Option<(u32, u32)>,
    pub answers: Arc<Mutex<Option<(Ticket, MemoryDone, u64)>>>,
    styles: Styles,
    icons: Icons,
    marks: Vec<Mark>,
    staged: Option<Staged>,
}
impl Proof {
    pub fn new(
        page: Page,
        wake: WakeHandle,
        resources: RenderResources,
        hub: Hub,
        descriptor: Descriptor,
    ) -> Self {
        Self {
            page: Some(page),
            wake,
            flow: LogicalFlow::new(&[TITLE, A, MEMORY, COMMAND, B, FOOTER]),
            anchor: Anchor::Block(FlowAnchor {
                block: MEMORY,
                within: 0.0,
                viewport_y: 20.0,
            }),
            panel: Panel::default(),
            hub,
            scope: MemoryScope::Machine("fixture".into()),
            epoch: 1,
            presented: None,
            focus: None,
            notice: None,
            builds: 0,
            work_passes: 0,
            inline: 0,
            budget: Duration::from_millis(2),
            placed: [false; 2],
            needs_frame: [true; 2],
            memory_clip: None,
            root: ROOT,
            memory: MEMORY,
            command: COMMAND,
            command_h: COMMAND,
            command_v: COMMAND,
            command_content: COMMAND,
            command_offset: [0.0; 2],
            command_drawn: false,
            probes: (0, 0),
            width: 299.5,
            title_height: 40.0,
            sent: 0,
            bump_at_paint: false,
            command_view: None,
            command_request: None,
            command_measured: None,
            command_geometry: None,
            answers: Arc::default(),
            styles: Styles::new(&*resources.shaper),
            icons: Icons::new(resources.atlas.clone()),
            resources,
            descriptor,
            marks: Vec::new(),
            staged: None,
        }
    }
    fn flow_anchor(&mut self, cx: &LogicalLayoutCx) -> Option<FlowAnchor> {
        match self.anchor {
            Anchor::Block(a) => Some(a),
            Anchor::Field { id, within, y } => Some(cx.local_top(id).map_or(
                FlowAnchor {
                    block: MEMORY,
                    within: 0.0,
                    viewport_y: 0.0,
                },
                |(block, top)| FlowAnchor {
                    block,
                    within: f64::from(top + within),
                    viewport_y: y,
                },
            )),
            Anchor::Row {
                inventory,
                row,
                within,
                y,
            } => self
                .page
                .as_mut()?
                .surface(inventory)?
                .row_content_top(row)
                .map(|top| FlowAnchor {
                    block: [A, B][inventory],
                    within: top + f64::from(within),
                    viewport_y: y,
                }),
        }
    }
    pub fn context(&self) -> Context {
        Context::capture(&self.panel, self.epoch)
    }
    pub fn finish_intent(&mut self, survives: bool) {
        let Some(staged) = self.staged.take() else {
            return;
        };
        let valid = survives
            && staged.previous.as_ref().is_some_and(|p| {
                staged.trigger == Some(p.field)
                    && staged.send.id == p.id
                    && staged.send.generation == p.generation
                    && self.focus == Some(p.field)
                    && p.context.current(&self.panel, self.epoch)
                    && self.panel.edit.as_ref().is_some_and(|e| {
                        e.id == p.id
                            && e.generation == p.generation
                            && e.state.revision() == staged.revision
                            && !e.saving
                    })
            });
        if valid
            && matches!(
                staged.send.kind,
                memory::Kind::Remember | memory::Kind::Edit
            )
        {
            self.sent += 1;
            let ticket = self.panel.track(&staged.send);
            let answers = self.answers.clone();
            let wake = self.wake.clone();
            let epoch = self.epoch;
            self.panel
                .watch()
                .expect("verified watch")
                .act(staged.send.act, move |done| {
                    assert!(
                        answers
                            .lock()
                            .unwrap()
                            .replace((ticket, done, epoch))
                            .is_none(),
                        "one Save answer slot"
                    );
                    wake.wake();
                });
        } else {
            self.notice = Some("Save was not sent: its displayed field or context changed.");
        }
        self.wake.wake();
    }
    pub fn answer(&mut self) {
        let answer = self.answers.lock().unwrap().take();
        if let Some((ticket, done, epoch)) = answer {
            if epoch == self.epoch {
                self.panel.answered(&ticket, done, "this machine");
            }
            self.wake.wake();
        }
    }
    pub fn staged_point(&self) -> Option<(Id, Point)> {
        self.staged
            .as_ref()?
            .previous
            .as_ref()
            .map(|p| (p.field, p.point))
    }
    pub fn remember_presented(&mut self, field: Id, point: Point) {
        self.presented = self.panel.edit.as_ref().map(|e| Presented {
            field,
            point,
            context: self.context(),
            id: e.id.clone(),
            generation: e.generation,
        });
    }
    fn set_extents(&mut self, cx: &mut LogicalLayoutCx) {
        for (at, id) in [A, B].into_iter().enumerate() {
            cx.set_span_extent(
                id,
                self.page
                    .as_mut()
                    .unwrap()
                    .surface(at)
                    .map_or(0.0, |s| s.content_extent()),
            );
        }
    }
    fn block_visible(&self, id: Id, rect: Rect, root: Rect) -> bool {
        self.flow.block_top(id).is_some_and(|top| {
            top + f64::from(rect.h) > self.flow.offset()
                && top < self.flow.offset() + f64::from(root.h)
        })
    }
    fn navigate(&mut self) {
        if let Some(nav) = self.flow.take_navigation() {
            self.anchor = Anchor::Block(nav);
            if let Some(inventory) = [A, B].iter().position(|id| *id == nav.block)
                && let Some(surface) = self.page.as_mut().unwrap().surface(inventory)
            {
                surface.set_external_offset(nav.within);
                if let ev_ui::surface::Anchor::Row { id, offset } = surface.anchor() {
                    self.anchor = Anchor::Row {
                        inventory,
                        row: id,
                        within: -offset,
                        y: nav.viewport_y,
                    };
                }
            }
        }
    }
    fn command_current(&self) -> bool {
        let page = self.page.as_ref().unwrap();
        let (Some(tag), Some(command), Some((width, scale))) =
            (page.tag(), page.command(), self.command_geometry)
        else {
            return false;
        };
        self.command_measured == Some(tag)
            && self.placed == [true; 2]
            && command.width == width
            && command.scale == scale
            && command.revision == tag.command_revision
            && command.epoch == self.resources.atlas.epoch()
            && !command.chunk.is_stale(&self.resources.atlas)
    }
}
impl App for Proof {
    fn pre_input(&mut self, cx: &mut EventCx, _target: Option<Id>, event: &Event) {
        let Event::Scroll(scroll) = event else {
            return;
        };
        let Some(view) = self.command_view.as_ref().filter(|v| {
            v.clip
                .contains(Point::new(scroll.position.0, scroll.position.1))
        }) else {
            return;
        };
        cx.handled();
        cx.request_frame();
        if view.geometry != self.builds
            || self.panel.stale()
            || view.tag != self.page.as_ref().and_then(Page::tag)
            || !self.command_current()
        {
            return;
        }
        let unit = if scroll.unit == ev_host::ScrollUnit::Lines {
            40.0
        } else {
            1.0
        };
        let at = self.command_request.get_or_insert(self.command_offset);
        for axis in 0..2 {
            let delta = [scroll.delta.0, scroll.delta.1][axis] * unit;
            if delta.is_finite() {
                at[axis] = (at[axis] - delta).clamp(0.0, view.maximum[axis]);
            }
        }
    }
    fn start(&mut self, cx: &mut EventCx) {
        self.wake.install(cx.host().waker());
        self.panel.show_scope(&self.hub, &self.scope);
    }
    fn wake(&mut self) -> bool {
        self.wake.take_dirty() | self.hub.wakes().take()
    }
    fn build(&mut self, ui: &mut Ui) {
        self.builds += 1;
        self.marks.clear();
        let previous = self.presented.clone();
        let trigger = ui.events().find_map(|e| {
            if matches!(&e.event, Event::Key(k) if k.key == Key::Enter && k.state == KeyState::Down)
            {
                e.target
            } else {
                None
            }
        });
        self.panel.sync();
        if let Some(notice) = self.page.as_ref().and_then(Page::notice) {
            self.notice.get_or_insert(notice);
        }
        let extents = [0, 1].map(|at| {
            self.page
                .as_mut()
                .and_then(|p| p.surface(at))
                .map_or(0.0, |s| s.content_extent())
        });
        self.command_measured = self.page.as_ref().and_then(Page::tag);
        let command_size = self
            .page
            .as_ref()
            .and_then(Page::command)
            .map_or(ev_draw::geom::Size::default(), |c| c.size);
        self.root = ui.scoped(ROOT);
        ui.logical_flow(
            ROOT,
            &mut self.flow,
            &Style::column().size(Sizing::Fixed(self.width), Sizing::GROW),
            |ui| {
                title_ui(ui, &self.styles, self.title_height);
                ui.virtual_span(A, extents[0], Role::List);

                self.memory = ui.scoped(MEMORY);
                ui.flow_block(
                    MEMORY,
                    &Style::column().size(Sizing::GROW, Sizing::FIT),
                    |ui| {
                        page_shell::section(
                            ui,
                            &self.styles,
                            ("memory-heading", 0.0),
                            "Memory",
                            |ui| {
                                let out = memory::show(
                                    ui,
                                    &self.styles,
                                    &mut self.marks,
                                    &mut self.panel,
                                    &Place {
                                        session: false,
                                        scope: "this machine",
                                    },
                                );
                                if let Some(send) = out.send {
                                    self.staged = Some(Staged {
                                        previous,
                                        trigger,
                                        revision: self
                                            .panel
                                            .edit
                                            .as_ref()
                                            .map_or(0, |e| e.state.revision()),
                                        send,
                                    });
                                }
                                if out.jump.is_some() {
                                    self.notice = Some("Jump is outside this proof.");
                                }
                                if let Some(notice) = self.notice {
                                    ui.label(Id::new("not-sent"), notice, &self.styles.label, true);
                                }
                            },
                        );
                    },
                );

                command_ui(
                    ui,
                    command_size,
                    [
                        &mut self.command,
                        &mut self.command_v,
                        &mut self.command_h,
                        &mut self.command_content,
                    ],
                    &mut self.command_offset,
                    self.command_request,
                );
                ui.virtual_span(B, extents[1], Role::List);
                ui.flow_block(
                    FOOTER,
                    &Style::column().size(Sizing::GROW, Sizing::Fixed(40.0)),
                    |_| {},
                );
            },
        );
        self.focus = ui.focused();
        self.command_request = None;
    }
    fn logical_layout(&mut self, cx: &mut LogicalLayoutCx) {
        self.placed = [false; 2];
        self.needs_frame = [true; 2];
        self.work_passes += 1;
        self.page.as_mut().unwrap().reset_probes();
        self.navigate();
        let page = self.page.as_mut().expect("page alive");
        if let Anchor::Row {
            inventory,
            row,
            within,
            ..
        } = self.anchor
            && let Some(s) = page.surface(inventory)
            && let Some(top) = s.row_content_top(row)
        {
            s.set_external_offset(top + f64::from(within));
        }
        if let Some(candidate) = page.take() {
            page.accept(candidate, self.descriptor, false);
            if let Anchor::Row {
                inventory,
                ref mut row,
                ref mut within,
                ..
            } = self.anchor
                && let Some(s) = page.surface(inventory)
                && let ev_ui::surface::Anchor::Row { id, offset } = s.anchor()
            {
                *row = id;
                *within = -offset;
            }
        }
        self.set_extents(cx);
        let anchor = self.flow_anchor(cx);
        let areas = [A, B].map(|id| cx.work_area(&self.flow, id, anchor));
        self.command_geometry = areas[0]
            .as_ref()
            .map(|area| (area.full_width().to_bits(), area.scale().0.to_bits()));
        if let Some(area) = areas[0].as_ref()
            && (self.descriptor.width != area.full_width().to_bits()
                || self.descriptor.scale != area.scale().0.to_bits()
                || self.descriptor.atlas != self.resources.atlas.epoch())
        {
            self.descriptor.serial += 1;
            self.descriptor.width = area.full_width().to_bits();
            self.descriptor.scale = area.scale().0.to_bits();
            self.descriptor.atlas = self.resources.atlas.epoch();
        }
        self.wake.submit(self.descriptor);
        let mut budget = inline_budget(self.budget, cx.remaining(), Duration::ZERO);
        let mut works = [None, None];
        self.inline = 0;
        for at in 0..2 {
            if let Some(area) = areas[at].as_ref()
                && let Some(s) = self.page.as_mut().unwrap().surface(at)
            {
                let ticks = self.resources.ticks.load(Ordering::SeqCst);
                let count = s.stats().prepares_inline;
                works[at] = Some(s.work_external(area, budget));
                self.inline += s.stats().prepares_inline - count;
                budget = budget.saturating_sub(Duration::from_nanos(
                    self.resources.ticks.load(Ordering::SeqCst) - ticks,
                ));
            }
        }
        self.set_extents(cx);
        let anchor = self.flow_anchor(cx);
        cx.resolve(&mut self.flow, anchor);
        for (at, work) in works.into_iter().enumerate() {
            if let Some(work) = work
                && let Some(span) = cx.span([A, B][at])
            {
                let result = self
                    .page
                    .as_mut()
                    .unwrap()
                    .surface(at)
                    .unwrap()
                    .place_external(work, span, areas[at].as_ref().unwrap().scale());
                self.placed[at] = result.is_ok();
                self.needs_frame[at] = match &result {
                    Ok(layout) => layout.needs_frame,
                    Err(_) => true,
                };
                if self.needs_frame[at] {
                    cx.request_frame();
                }
            }
        }
    }
    fn paint(&mut self, cx: &mut PaintCx) {
        if std::mem::take(&mut self.bump_at_paint) {
            super::rig::bump_epoch(&self.resources.atlas);
        }
        self.probes = self.page.as_ref().unwrap().probes();
        self.command_drawn = false;
        self.command_view = None;
        for at in 0..2 {
            if self.placed[at] {
                let surface = self.page.as_mut().unwrap().surface(at).unwrap();
                if surface.external_current() {
                    surface.paint(cx.frame());
                } else {
                    self.placed[at] = false;
                    cx.request_frame();
                }
            }
        }
        let root = cx.rect(self.root).unwrap();
        if let Some(rect) = cx
            .rect(self.command)
            .filter(|r| self.block_visible(COMMAND, *r, root))
            && let clip = rect.intersect(root)
            && !clip.is_empty()
        {
            self.command_view = Some(CommandView {
                clip,
                tag: None,
                geometry: self.builds,
                maximum: [0.0; 2],
            });
        }
        if self.page.as_ref().unwrap().command().is_some()
            && !self.command_current()
            // a committed command can need one UI measurement after failure.
            // rebuilding a stale resource stamp still needs a living owner.
            && (self.command_measured != self.page.as_ref().and_then(Page::tag)
                || self.placed != [true; 2]
                || self.page.as_ref().unwrap().notice().is_none())
            && cx
                .rect(self.command)
                .is_some_and(|r| self.block_visible(COMMAND, r, root))
        {
            cx.request_frame();
        }
        self.memory_clip = cx
            .rect(self.memory)
            .filter(|r| self.block_visible(MEMORY, *r, root))
            .map(|r| r.intersect(root))
            .filter(|r| !r.is_empty());
        if let Some(clip) = self.memory_clip {
            let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
            for mark in &self.marks {
                if let Some(rect) = cx.rect(mark.id) {
                    self.icons
                        .paint_in(cx, mark.icon, mark.size, rect, mark.slot, slot);
                }
            }
        }
        if self.command_current()
            && let Some(command) = self.page.as_ref().unwrap().command()
            && let Some(rect) = cx.rect(self.command)
            && self.block_visible(COMMAND, rect, root)
            && let clip = rect.intersect(root)
            && !clip.is_empty()
            && let Some(inner) = cx.rect(self.command_h)
            && let clip = clip.intersect(inner)
            && !clip.is_empty()
        {
            let content = cx.rect(self.command_content).unwrap();
            let vertical = cx.rect(self.command_v).unwrap();
            let origin = content.min();
            let slot = cx.frame().slot(Slot::new(origin, clip, 1.0));
            cx.frame().draw(&command.chunk, slot);
            self.command_drawn = true;
            self.command_offset = [
                (inner.x - content.x).max(0.0),
                (vertical.y - inner.y).max(0.0),
            ];
            self.command_view = Some(CommandView {
                clip,
                tag: self.page.as_ref().and_then(Page::tag),
                geometry: self.builds,
                maximum: [
                    (content.w - inner.w).max(0.0),
                    (content.h - vertical.h).max(0.0),
                ],
            });
        }
    }
}

fn command_ui(
    ui: &mut Ui,
    command_size: ev_draw::geom::Size,
    ids: [&mut Id; 4],
    offsets: &mut [f32; 2],
    request: Option<[f32; 2]>,
) {
    let [command, vertical, horizontal, content] = ids;

    *command = ui.scoped(COMMAND);
    ui.flow_block(
        COMMAND,
        &Style::column().size(Sizing::GROW, Sizing::Fixed(160.0)),
        |ui| {
            if let Some(at) = request {
                ui.set_scroll_offset(Id::new("vertical"), at[1]);
            }
            *vertical = ui.scoped(Id::new("vertical"));
            offsets[1] = ui.scroll_offset_of(Id::new("vertical"));
            ui.scroll(
                Id::new("vertical"),
                &Style::column().size(Sizing::GROW, Sizing::GROW),
                |ui| {
                    *horizontal = ui.scoped(Id::new("horizontal"));
                    if let Some(at) = request {
                        ui.set_scroll_offset(Id::new("horizontal"), at[0]);
                    }
                    offsets[0] = ui.scroll_offset_of(Id::new("horizontal"));
                    ui.scroll(
                        Id::new("horizontal"),
                        &Style::row().size(Sizing::GROW, Sizing::Fixed(command_size.h)),
                        |ui| {
                            *content = ui.scoped(Id::new("command-chunk"));
                            ui.container(
                                Id::new("command-chunk"),
                                &Style::column().size(
                                    Sizing::Fixed(command_size.w),
                                    Sizing::Fixed(command_size.h),
                                ),
                                |_| {},
                            );
                        },
                    );
                },
            );
        },
    );
}

fn title_ui(ui: &mut Ui, styles: &Styles, height: f32) {
    ui.flow_block(
        TITLE,
        &Style::column().size(Sizing::GROW, Sizing::Fixed(height)),
        |ui| {
            page_shell::words(
                ui,
                Id::new("title"),
                "Machine embedding proof",
                &styles.ui,
                (0.0, false),
            );
        },
    );
}
