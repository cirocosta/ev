//! The demo's application: an editor, a preview of the same text, and the
//! hooks the scripted run uses.

use ev_draw::color::Palette;
use ev_host::{Appearance, Event};
use ev_ui::{App, Capture, Context, EventCx, FrameStats, Id, PaintCx, Sizing, Style, Theme, Ui};

use ev_edit::editor::{EditEnv, Editor, EditorEvent};
use ev_edit::palette::set_palette;
use ev_edit::preview::Preview;

/// One frame's measurements, for the scripted run.
pub struct FrameSample {
    /// UI-thread CPU time before the present, nanoseconds.
    pub cpu: u64,
    /// Allocations on the UI thread over the frame cycle.
    pub allocs: u64,
    /// Time since the previous frame began, nanoseconds.
    pub interval: u64,
}

/// Steers the application from frame callbacks.
pub trait Script {
    /// Called at the start of every frame, before the tree is built.
    fn frame(&mut self, demo: &mut Demo, ui: &mut Ui, sample: Option<&FrameSample>);
}

/// Where a capture goes.
pub type Sink = Box<dyn FnMut(u64, &Capture)>;

const EDITOR: Id = Id::new("editor");
const PREVIEW: Id = Id::new("preview");

/// The application.
pub struct Demo {
    pub editor: Editor,
    pub preview: Preview,
    palettes: [Palette; 2],
    dark: bool,
    theme: Theme,
    script: Option<Box<dyn Script>>,
    sink: Option<Sink>,
    allocs_before: u64,
    previous_start: Option<ev_host::Time>,
    /// The revision of the editor's text the preview shows.
    preview_rev: u64,
    preview_due: Option<ev_host::Time>,
    pub path: String,
}

/// The theme for a palette choice: the toolkit's, plus the editor's slots.
pub fn make_theme(cx: &Context, dark: bool) -> Theme {
    let mut theme = if dark {
        Theme::dark(&*cx.shaper)
    } else {
        Theme::light(&*cx.shaper)
    };
    set_palette(&mut theme.palette, dark);
    theme
}

impl Demo {
    /// The application, with `text` open as `path`.
    pub fn new(cx: &Context, path: &str, text: &str) -> Demo {
        let dark = cx.appearance == Appearance::Dark;
        let env = EditEnv::from(cx);
        let mut editor = Editor::new(EDITOR, env.clone());
        editor.open(path, text, Some("v1".into()), 1);
        editor.request_focus();
        let mut preview = Preview::new(PREVIEW, env);
        preview.set_source(path, text);
        let palettes = [false, true].map(|d| make_theme(cx, d).palette);
        let preview_rev = editor.document().buffer().revision();
        Demo {
            editor,
            preview,
            theme: make_theme(cx, dark),
            palettes,
            dark,
            script: None,
            sink: None,
            allocs_before: 0,
            previous_start: None,
            preview_rev,
            preview_due: None,
            path: path.to_owned(),
        }
    }

    pub fn set_script(&mut self, script: impl Script + 'static) {
        self.script = Some(Box::new(script));
    }

    pub fn set_sink(&mut self, sink: Sink) {
        self.sink = Some(sink);
    }

    pub fn set_dark(&mut self, ui: &mut Ui, dark: bool) {
        self.dark = dark;
        ui.set_palette(self.palettes[usize::from(dark)].clone());
    }

    /// Opens `text` as `path` in the editor and the preview.
    pub fn open(&mut self, path: &str, text: &str) {
        self.editor.open(path, text, Some("v1".into()), 1);
        self.editor.request_focus();
        self.preview.set_source(path, text);
        self.preview_rev = self.editor.document().buffer().revision();
        path.clone_into(&mut self.path);
    }

    fn sample(&mut self, ui: &Ui) -> Option<FrameSample> {
        let allocs_now = ev_gauge::alloc::thread_counts().0;
        let delta = allocs_now - self.allocs_before;
        let start = ui.frame_time().now;
        let interval = self
            .previous_start
            .map_or(0, |p| start.since(p).as_nanos() as u64);
        self.previous_start = Some(start);
        self.allocs_before = allocs_now;
        let stats: &FrameStats = ui.stats();
        if stats.frames == 0 {
            return None;
        }
        let p = &stats.phases;
        Some(FrameSample {
            cpu: p.input + p.build + p.layout + p.hash + p.paint,
            allocs: delta,
            interval,
        })
    }

    /// Keeps the preview on the editor's text, a moment after it changes.
    fn refresh_preview(&mut self, ui: &mut Ui) {
        let rev = self.editor.document().buffer().revision();
        if rev == self.preview_rev {
            self.preview_due = None;
            return;
        }
        let now = ui.now();
        let due = *self
            .preview_due
            .get_or_insert(now + std::time::Duration::from_millis(250));
        if now >= due {
            self.preview.set_source(&self.path, &self.editor.text());
            self.preview_rev = rev;
            self.preview_due = None;
        } else {
            ui.request_frame_at(due);
        }
    }
}

impl App for Demo {
    fn build(&mut self, ui: &mut Ui) {
        let sample = self.sample(ui);
        if let Some(mut script) = self.script.take() {
            script.frame(self, ui, sample.as_ref());
            self.script = Some(script);
        }
        self.refresh_preview(ui);
        let row = Style::row().grow().gap(1.0);
        ui.container(Id::new("root"), &row, |ui| {
            let left = Style::column().grow();
            ui.container(Id::new("left"), &left, |ui| {
                ui.scope(Id::new("editor-scope"), |ui| {
                    self.editor.show(ui);
                });
            });
            let right = Style::column().size(Sizing::Fixed(520.0), Sizing::GROW);
            ui.container(Id::new("right"), &right, |ui| {
                ui.scope(Id::new("preview-scope"), |ui| {
                    self.preview.show(ui);
                });
            });
        });
        // the application hosts what the editor asks for: here, a save is
        // an acknowledgement, since the demo writes nothing
        for event in self.editor.take_events() {
            if let EditorEvent::Save(request) = event {
                let version = request.version.clone();
                self.editor.save_succeeded(&request, version);
            }
        }
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        self.editor.paint(cx);
        self.preview.paint(cx);
    }

    fn wake(&mut self) -> bool {
        // workers (highlighting, find, markers) answered: draw what they
        // say, unless it is out of view
        self.editor.wants_frame()
    }

    fn event(&mut self, cx: &mut EventCx, _target: Option<Id>, event: &Event) {
        if let Event::Appearance(appearance) = event {
            let dark = *appearance == Appearance::Dark;
            if dark != self.dark {
                self.dark = dark;
                self.theme.palette = self.palettes[usize::from(dark)].clone();
                cx.set_theme(self.theme.clone());
            }
        }
    }

    fn captured(&mut self, tag: u64, capture: &Capture) {
        if let Some(sink) = &mut self.sink {
            sink(tag, capture);
        }
    }
}
