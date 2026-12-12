//! The images demo: a scrolling surface of rows that hold screenshots (PNG
//! and JPEG, generated here), an SVG, three Mermaid diagrams (one large
//! enough to need tiles), a failed image, a diagram that does not parse,
//! and text between them. Run it with
//!
//! ```sh
//! cargo run --release -p ev-desk --example images_demo
//! cargo run --release -p ev-desk --example images_demo -- --auto --screenshot /tmp/ev-images
//! ```
//!
//! `--auto` drives the window with no human, switches the theme, squeezes
//! the budgets, and prints a report; with `--screenshot DIR` it also
//! writes PNG files of the window's content into `DIR`.
//!
//! How the pieces fit, which is what an application's row painters do:
//!
//! - A row paints in `prepare`, on the pool (or on the UI thread within the
//!   surface's budget), and calls `place_image_with` for each picture. The
//!   chunk holds the picture by key; nothing decodes there.
//! - The loaders run on the image store's workers: decode and downscale a
//!   PNG, rasterize an SVG for the device scale, lay a diagram out, make
//!   a tile.
//! - A row that guessed a size (a diagram before its layout) is prepared
//!   again: the store's `drain_changed` names its key in `App::wake`, and
//!   the application bumps that row's revision. A row whose size was
//!   known needs nothing: its chunk already holds the draw, which shows
//!   the picture when the renderer finds it ready.

// demo arithmetic on small counts and pixel values; rows are synthetic
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::unreadable_literal,
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::cast_lossless,
    clippy::collapsible_if
)]

#[cfg(target_os = "macos")]
use ev_gauge::alloc::Counting;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: Counting = Counting;

#[cfg(target_os = "macos")]
fn main() {
    demo::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("the images demo needs macOS");
}

#[cfg(target_os = "macos")]
mod demo {
    use std::collections::HashMap;
    use std::fmt::Write as _;
    use std::io::{BufWriter, Cursor};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    use ev_draw::color::{Paint, PaletteIndex, Rgba};
    use ev_draw::geom::{Point, Rect, Size};
    use ev_draw::image::{
        Budgets, ImageKey, ImageState, ImageStore, ImageStyle, Pixels, Placed, place_image_with,
    };
    use ev_draw::instance::Instance;
    use ev_draw::text::{Lines, ShapeCache, Shaper, StyleRun, TextStyle};
    use ev_host::{Command, Event, WindowOptions};
    use ev_raster::{Raster, decode, diagram, svg};
    use ev_ui::surface::{Anchor, Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface};
    use ev_ui::{
        App, Capture, Context, EventCx, Id, PaintCx, Sizing, Style, SurfaceView, Theme, Ui, slot,
    };
    use parking_lot::Mutex;

    // ---- rows ----

    const SIDE: f32 = 28.0;
    const COLUMN: f32 = 760.0;
    /// The tallest a screenshot shows, in points.
    const MAX_PICTURE: f32 = 420.0;

    /// A paint slot of the demo, past the theme's.
    const PLACEHOLDER: u8 = 16;
    const PANEL: u8 = 17;

    #[derive(Clone)]
    enum Kind {
        Heading(&'static str),
        Text(&'static str),
        /// A screenshot attached to a message: encoded bytes the
        /// application holds, and the size its metadata states.
        Picture {
            label: &'static str,
            bytes: Arc<Vec<u8>>,
            size: (u32, u32),
        },
        Svg {
            source: Arc<str>,
        },
        Diagram {
            label: &'static str,
            source: Arc<str>,
        },
    }

    struct RowData {
        id: u64,
        rev: u32,
        kind: Kind,
    }

    #[derive(Clone)]
    struct DemoRow(Arc<RowData>);

    impl Row for DemoRow {
        fn id(&self) -> u64 {
            self.0.id
        }

        fn rev(&self) -> u32 {
            self.0.rev
        }

        fn depth(&self) -> u8 {
            0
        }
    }

    #[derive(Clone)]
    struct Rows(Arc<Vec<DemoRow>>);

    impl RowList for Rows {
        type Row = DemoRow;

        fn len(&self) -> usize {
            self.0.len()
        }

        fn get(&self, index: usize) -> Option<DemoRow> {
            self.0.get(index).cloned()
        }
    }

    // ---- generated content ----

    fn mix(mut x: u64) -> u64 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }

    struct Canvas {
        w: u32,
        h: u32,
        rgb: Vec<u8>,
    }

    impl Canvas {
        fn new(w: u32, h: u32, color: [u8; 3]) -> Self {
            let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
            for _ in 0..w * h {
                rgb.extend(color);
            }
            Self { w, h, rgb }
        }

        fn fill(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 3]) {
            for yy in y.min(self.h)..(y + h).min(self.h) {
                for xx in x.min(self.w)..(x + w).min(self.w) {
                    let at = (yy * self.w + xx) as usize * 3;
                    self.rgb[at..at + 3].copy_from_slice(&color);
                }
            }
        }
    }

    /// A mock window screenshot: a title bar with traffic lights, a sidebar
    /// of list rows, text lines, a code block and a button. A row of pure
    /// red, green and blue swatches sits under the title bar, so colors can
    /// be checked in a capture.
    fn screenshot(w: u32, h: u32, seed: u64) -> Canvas {
        let unit = (w / 100).max(4);
        let mut c = Canvas::new(w, h, [246, 247, 249]);
        c.fill(0, 0, w, unit * 3, [58, 61, 68]);
        for (n, color) in [[255, 95, 87], [254, 188, 46], [40, 200, 64]]
            .iter()
            .enumerate()
        {
            c.fill(unit + n as u32 * unit * 2, unit, unit, unit, *color);
        }
        for (n, color) in [[255, 0, 0], [0, 255, 0], [0, 0, 255]].iter().enumerate() {
            c.fill(
                w - unit * 12 + n as u32 * unit * 4,
                unit / 2,
                unit * 3,
                unit * 2,
                *color,
            );
        }
        let side = w / 5;
        c.fill(0, unit * 3, side, h, [226, 229, 235]);
        for n in 0..(h / (unit * 4)).saturating_sub(2) {
            let tone = if n % 3 == 0 {
                [31, 111, 235]
            } else {
                [160, 166, 176]
            };
            let width = side * (5 + (mix(seed + u64::from(n)) % 4) as u32) / 10;
            c.fill(unit, unit * 5 + n * unit * 3, width, unit, tone);
        }
        let left = side + unit * 2;
        let mut y = unit * 5;
        let mut n = 0u64;
        while y + unit * 3 < h {
            if n % 7 == 6 {
                let block = unit * 8;
                c.fill(
                    left,
                    y,
                    w - left - unit * 2,
                    block.min(h - y - unit),
                    [32, 35, 41],
                );
                for line in 0..3 {
                    let width = (w - left) / 2 * (3 + (mix(seed + n + line) % 5) as u32) / 8;
                    c.fill(
                        left + unit,
                        y + unit + line as u32 * unit * 2,
                        width,
                        unit,
                        [120, 200, 160],
                    );
                }
                y += block + unit * 2;
            } else {
                let width = (w - left - unit * 2) * (5 + (mix(seed * 3 + n) % 6) as u32) / 10;
                c.fill(left, y, width, unit, [60, 64, 72]);
                y += unit * 2;
            }
            n += 1;
        }
        c.fill(
            w - unit * 14,
            h - unit * 5,
            unit * 12,
            unit * 3,
            [31, 111, 235],
        );
        c
    }

    fn encode_png(c: &Canvas) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(Cursor::new(&mut out), c.w, c.h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder
            .write_header()
            .and_then(|mut w| w.write_image_data(&c.rgb))
            .expect("encodes a png");
        out
    }

    fn encode_jpeg(c: &Canvas) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
            .encode(&c.rgb, c.w, c.h, image::ExtendedColorType::Rgb8)
            .expect("encodes a jpeg");
        out
    }

    /// A photograph-like picture: smooth color fields and noise.
    fn photo(w: u32, h: u32) -> Canvas {
        let mut c = Canvas::new(w, h, [0, 0, 0]);
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                let sky = [
                    (70.0 + 120.0 * fy) as u8,
                    (130.0 + 80.0 * fy) as u8,
                    (220.0 - 40.0 * fy) as u8,
                ];
                let hill = ((fx * 6.0).sin() * 0.06 + 0.62) > fy;
                let base = if hill {
                    [40, (110.0 + 60.0 * fx) as u8, 60]
                } else {
                    sky
                };
                let noise = (mix(u64::from(y) * 8191 + u64::from(x)) % 13) as u8;
                let at = (y * w + x) as usize * 3;
                for k in 0..3 {
                    c.rgb[at + k] = base[k].saturating_add(noise);
                }
            }
        }
        c
    }

    const FLOWCHART: &str = "flowchart LR\n    U[\"User\"] --> A{\"Authenticated?\"}\n    A -->|yes| S[\"Session\"]\n    A -->|no| L[\"Login form\"]\n    L --> U\n    S --> D(\"Dashboard\")\n    S --> F[(\"Database\")]\n";
    const SEQUENCE: &str = "sequenceDiagram\n    participant V as Viewer\n    participant S as Server\n    participant M as Model\n    V->>S: submit prompt\n    S->>M: stream request\n    M-->>S: tokens\n    S-->>V: events\n    Note over V,S: the viewer folds the events\n    V->>S: approve tool call\n";
    const BROKEN: &str = "flowchart LR\n    A --> B\n    B --> C\n    C ??? D\n";
    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 150" width="420" height="150"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#1f6feb"/><stop offset="1" stop-color="#7a5ec2"/></linearGradient></defs><rect x="2" y="2" width="416" height="146" rx="12" fill="#f5f6f8" stroke="#d0d4da"/><rect x="20" y="30" width="110" height="60" rx="8" fill="url(#g)"/><circle cx="200" cy="60" r="30" fill="#ee8f86"/><polygon points="270,90 310,30 350,90" fill="#86c79a"/><path d="M20 120 C 120 70, 220 150, 400 110" fill="none" stroke="#1b1d21" stroke-width="3"/><text x="20" y="20" font-size="14" fill="#1b1d21">A static SVG: text, shapes, a gradient</text></svg>"##;

    /// A diagram with two branches per step: wide and tall enough to need
    /// many tiles.
    fn large_diagram() -> String {
        let mut s = String::from("flowchart TD\n");
        for n in 0..36 {
            let _ = writeln!(
                s,
                "    A{n}[\"Stage {n} accepts the request\"] --> B{n}[\"Left branch of stage {n}\"]"
            );
            let _ = writeln!(s, "    A{n} --> C{n}[\"Right branch of stage {n}\"]");
            let _ = writeln!(s, "    B{n} --> A{}", n + 1);
            let _ = writeln!(s, "    C{n} --> A{}", n + 1);
        }
        s
    }

    const INTRO: &str = "This feed holds the kinds of picture the session viewer shows. Screenshots decode and shrink on a worker, an SVG rasterizes at the display's scale, and a Mermaid diagram lays out once and rasterizes one tile at a time, only when its tile comes near the view.";
    const BETWEEN: [&str; 4] = [
        "The window kept its layout while the pictures below were made: each row held the size its source stated, so nothing moved when a picture arrived.",
        "A picture that is not ready draws a placeholder of its size; the frame that finds it ready draws it, with no new prepare for the row.",
        "Tiles of a diagram outside the window are never rasterized, and the least recently drawn picture goes first when the budgets are over.",
        "A theme switch rasterizes the diagram again in the new colors while the old tiles keep showing.",
    ];

    fn rows(live: &Live) -> Vec<DemoRow> {
        let mut out: Vec<Kind> = vec![Kind::Heading("Pictures in the feed"), Kind::Text(INTRO)];
        let png = |w, h, seed| {
            let bytes = Arc::new(encode_png(&screenshot(w, h, seed)));
            (bytes, (w, h))
        };
        let (b, s) = png(1600, 900, 1);
        out.push(Kind::Picture {
            label: "PNG screenshot, 1600 x 900",
            bytes: b,
            size: s,
        });
        out.push(Kind::Text(BETWEEN[0]));
        let (b, s) = png(640, 400, 2);
        out.push(Kind::Picture {
            label: "PNG screenshot, 640 x 400",
            bytes: b,
            size: s,
        });
        let jpeg = Arc::new(encode_jpeg(&photo(1200, 800)));
        out.push(Kind::Picture {
            label: "JPEG photo, 1200 x 800",
            bytes: jpeg,
            size: (1200, 800),
        });
        out.push(Kind::Text(BETWEEN[1]));
        let (b, s) = png(2880, 1800, 3);
        out.push(Kind::Picture {
            label: "PNG screenshot, 2880 x 1800, shrunk to 2048 on decode",
            bytes: b,
            size: s,
        });
        out.push(Kind::Picture {
            label: "PNG screenshot, 480 x 1100, tall",
            bytes: png(480, 1100, 4).0,
            size: (480, 1100),
        });
        out.push(Kind::Heading("A picture that cannot be read"));
        let mut bad = encode_png(&screenshot(800, 500, 5));
        bad.truncate(bad.len() / 3);
        out.push(Kind::Picture {
            label: "PNG cut short",
            bytes: Arc::new(bad),
            size: (800, 500),
        });
        out.push(Kind::Picture {
            label: "A text file named like an image",
            bytes: Arc::new(b"not an image at all".to_vec()),
            size: (400, 200),
        });
        out.push(Kind::Heading("Static SVG"));
        out.push(Kind::Svg { source: SVG.into() });
        out.push(Kind::Text(BETWEEN[2]));
        out.push(Kind::Heading("Mermaid diagrams"));
        out.push(Kind::Diagram {
            label: "flowchart",
            source: FLOWCHART.into(),
        });
        out.push(Kind::Diagram {
            label: "sequenceDiagram",
            source: SEQUENCE.into(),
        });
        out.push(Kind::Text(BETWEEN[3]));
        out.push(Kind::Diagram {
            label: "flowchart, large: many tiles",
            source: large_diagram().into(),
        });
        out.push(Kind::Diagram {
            label: "flowchart that does not parse",
            source: BROKEN.into(),
        });
        out.push(Kind::Text("The end of the feed."));
        live.ids.lock().clear();
        out.into_iter()
            .enumerate()
            .map(|(n, kind)| {
                DemoRow(Arc::new(RowData {
                    id: n as u64 + 1,
                    rev: 0,
                    kind,
                }))
            })
            .collect()
    }

    // ---- what the UI thread spent on images, and what the workers made ----

    /// Counters and the thread the UI runs on.
    #[derive(Default)]
    struct Live {
        ui: OnceLock<ThreadId>,
        /// The longest a call that is about images took on the UI thread,
        /// in nanoseconds: placing in `prepare`, draining in `wake`.
        longest_call: AtomicU64,
        pictures: AtomicU64,
        svgs: AtomicU64,
        tiles: AtomicU64,
        layouts: AtomicU64,
        /// Rows of each key that were prepared with a guessed size.
        ids: Mutex<HashMap<ImageKey, Vec<u64>>>,
    }

    impl Live {
        /// Times `work` and, on the UI thread, keeps the longest.
        fn timed<R>(&self, work: impl FnOnce() -> R) -> R {
            let started = Instant::now();
            let value = work();
            if self.ui.get() == Some(&std::thread::current().id()) {
                let nanos = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                self.longest_call.fetch_max(nanos, Ordering::Relaxed);
            }
            value
        }
    }

    fn pixels(raster: Raster) -> Result<Pixels, String> {
        if raster.premultiplied {
            Pixels::from_premultiplied(raster.width, raster.height, raster.rgba)
        } else {
            Pixels::from_straight(raster.width, raster.height, raster.rgba)
        }
    }

    /// Diagrams laid out so far, and their themed rasterizers.
    #[derive(Default)]
    struct Diagrams {
        laid_out: Mutex<HashMap<ImageKey, Result<Arc<diagram::Diagram>, String>>>,
        themed: Mutex<HashMap<(ImageKey, bool), Arc<diagram::Themed>>>,
    }

    impl Diagrams {
        fn get(&self, key: ImageKey) -> Option<Result<Arc<diagram::Diagram>, String>> {
            self.laid_out.lock().get(&key).cloned()
        }

        fn themed(&self, key: ImageKey, dark: bool) -> Result<Arc<diagram::Themed>, String> {
            let diagram = self.get(key).ok_or("the diagram is not laid out")??;
            Ok(self
                .themed
                .lock()
                .entry((key, dark))
                .or_insert_with(|| {
                    diagram.themed(if dark {
                        diagram::Colors::dark()
                    } else {
                        diagram::Colors::light()
                    })
                })
                .clone())
        }
    }

    // ---- painting a row ----

    #[derive(Copy, Clone)]
    struct Styles {
        body: TextStyle,
        dim: TextStyle,
        heading: TextStyle,
        mono: TextStyle,
    }

    impl Styles {
        fn new(shaper: &dyn Shaper) -> Self {
            let regular = shaper.font("system-ui", 400, false);
            let semibold = shaper.font("system-ui", 600, false);
            let mono = shaper.font("ui-monospace", 400, false);
            let style = |font, size: f32, line: f32, slot: u8| TextStyle {
                font,
                size,
                line_height: line,
                paint: Paint::indexed(slot),
                underline: false,
                strike: false,
                background: None,
            };
            Self {
                body: style(regular, 14.0, 20.0, slot::TEXT),
                dim: style(regular, 12.0, 16.0, slot::TEXT_DIM),
                heading: style(semibold, 20.0, 26.0, slot::TEXT),
                mono: style(mono, 12.0, 17.0, slot::TEXT),
            }
        }
    }

    struct DemoPrepare {
        store: ImageStore,
        shapes: Arc<ShapeCache>,
        styles: Styles,
        dark: AtomicBool,
        diagrams: Arc<Diagrams>,
        live: Arc<Live>,
    }

    /// Shapes `text` in `style`, breaks it for `width`, puts it at `at`;
    /// returns the height of its lines.
    fn put(
        prep: &DemoPrepare,
        cx: &mut PrepareCx<'_>,
        text: &str,
        style: TextStyle,
        at: Point,
        width: Option<f32>,
    ) -> f32 {
        let runs = [StyleRun {
            len: u32::try_from(text.len()).unwrap_or(u32::MAX),
            style,
        }];
        let words = prep.shapes.shape(cx.shaper, text, &runs);
        let mut lines = Lines::default();
        words.wrap(width, &mut lines);
        let height = lines.size.h;
        cx.builder
            .text(at, &words, &Arc::new(lines), cx.shaper, cx.atlas, cx.scale);
        height
    }

    /// The size a screenshot shows at in points: its pixels at 2x, no
    /// wider than the column, no taller than `MAX_PICTURE`.
    fn picture_size(pixels: (u32, u32), column: f32) -> (f32, f32) {
        let (mut w, mut h) = (pixels.0 as f32 / 2.0, pixels.1 as f32 / 2.0);
        if w > column {
            h *= column / w;
            w = column;
        }
        if h > MAX_PICTURE {
            w *= MAX_PICTURE / h;
            h = MAX_PICTURE;
        }
        (w.max(1.0), h.max(1.0))
    }

    impl DemoPrepare {
        fn column(width: f32) -> f32 {
            (width - 2.0 * SIDE).clamp(120.0, COLUMN)
        }

        fn is_dark(&self) -> bool {
            self.dark.load(Ordering::Relaxed)
        }

        fn message(&self, cx: &mut PrepareCx<'_>, y: f32, label: &str, reason: &str) -> f32 {
            let column = Self::column(cx.width);
            let card = Rect::new(SIDE, y, column, 64.0);
            cx.builder
                .back(Instance::quad(card, Paint::indexed(PANEL)).radius(8.0));
            put(
                self,
                cx,
                label,
                self.styles.dim,
                Point::new(SIDE + 12.0, y + 8.0),
                Some(column - 24.0),
            );
            let h = put(
                self,
                cx,
                reason,
                self.styles.body,
                Point::new(SIDE + 12.0, y + 28.0),
                Some(column - 24.0),
            );
            (h + 28.0).max(48.0) + 16.0
        }

        fn picture(
            &self,
            cx: &mut PrepareCx<'_>,
            row: &RowData,
            (label, bytes, size): (&str, &Arc<Vec<u8>>, (u32, u32)),
        ) -> f32 {
            let column = Self::column(cx.width);
            put(
                self,
                cx,
                label,
                self.styles.dim,
                Point::new(SIDE, 6.0),
                Some(column),
            );
            let key = ImageKey::of(label.as_bytes());
            // the metadata gives the size: what the decode will make
            let shrunk = decode::target_size(size.0, size.1, decode::Target::default());
            let (w, h) = picture_size(shrunk, column);
            let rect = Rect::new(SIDE, 26.0, w, h);
            let live = Arc::clone(&self.live);
            let bytes = Arc::clone(bytes);
            self.live.timed(|| {
                self.store.register(key, Some(shrunk), move |ctx| {
                    live.pictures.fetch_add(1, Ordering::Relaxed);
                    let raster = decode::decode(
                        &bytes,
                        &decode::Limits::default(),
                        decode::Target::default(),
                        |w, h| ctx.set_size(w, h),
                    )?;
                    pixels(raster)
                });
            });
            let style = ImageStyle {
                radius: 8.0,
                placeholder: Paint::indexed(PLACEHOLDER),
                ..ImageStyle::default()
            };
            let placed = self
                .live
                .timed(|| place_image_with(cx.builder, rect, key, &self.store, &style));
            match placed {
                Placed::Failed(reason) => {
                    // a failed picture: the message in its place
                    26.0 + self.message(cx, 26.0, "This image could not be shown", &reason) + 6.0
                }
                placed => {
                    // the store reports the key if the load fails or the size
                    // turns out different: this row is the one to prepare
                    if matches!(placed, Placed::Pending { .. }) {
                        self.live.ids.lock().entry(key).or_default().push(row.id);
                    }
                    cx.builder.fore(
                        Instance::quad(rect, Paint::Literal(Rgba::TRANSPARENT))
                            .radius(8.0)
                            .border(1.0, Paint::indexed(slot::BORDER)),
                    );
                    26.0 + h + 14.0
                }
            }
        }

        fn svg(&self, cx: &mut PrepareCx<'_>, source: &Arc<str>) -> f32 {
            let column = Self::column(cx.width);
            put(
                self,
                cx,
                "svg",
                self.styles.dim,
                Point::new(SIDE, 6.0),
                Some(column),
            );
            let key = ImageKey::of(source.as_bytes());
            let Some(logical) = svg::size_hint(source) else {
                return 26.0
                    + self.message(cx, 26.0, "SVG could not render", "The SVG has no size");
            };
            let display = svg::display_size(logical, column);
            // the raster for this display size and scale, from the ladder
            let limit = (
                (logical.0 * 2.0).ceil().min(1600.0) as u32,
                (logical.1 * 2.0).ceil().min(1600.0) as u32,
            );
            let size = svg::raster_size(display, cx.scale.0, limit);
            let key = key.derive(&[u64::from(size.0), u64::from(size.1)]);
            let (source, live) = (Arc::clone(source), Arc::clone(&self.live));
            self.live.timed(|| {
                self.store.register(key, Some(size), move |_| {
                    live.svgs.fetch_add(1, Ordering::Relaxed);
                    let picture = svg::prepare(&source)?;
                    pixels(picture.render(size.0, size.1)?)
                });
            });
            let rect = Rect::new(SIDE, 26.0, display.0, display.1);
            let style = ImageStyle {
                placeholder: Paint::Literal(Rgba::TRANSPARENT),
                ..ImageStyle::default()
            };
            let placed = self
                .live
                .timed(|| place_image_with(cx.builder, rect, key, &self.store, &style));
            if let Placed::Failed(reason) = placed {
                return 26.0 + self.message(cx, 26.0, "SVG could not render", &reason);
            }
            26.0 + display.1 + 14.0
        }

        fn diagram(
            &self,
            cx: &mut PrepareCx<'_>,
            row: &RowData,
            (label, source): (&str, &Arc<str>),
        ) -> f32 {
            let column = Self::column(cx.width);
            let key = ImageKey::of(source.as_bytes());
            let layout_key = key.derive(&[0xD1A6]);
            let (diagrams, live, text) = (
                Arc::clone(&self.diagrams),
                Arc::clone(&self.live),
                Arc::clone(source),
            );
            self.live.timed(|| {
                self.store.request(layout_key, move |_| {
                    live.layouts.fetch_add(1, Ordering::Relaxed);
                    let made = diagram::layout(&text).map(Arc::new);
                    let status = made.as_ref().map(|_| ()).map_err(Clone::clone);
                    diagrams.laid_out.lock().insert(layout_key, made);
                    status?;
                    Pixels::from_straight(1, 1, vec![0; 4])
                });
            });
            let panel_top = 4.0;
            let header = 26.0;
            let state = self.live.timed(|| self.store.get(layout_key));
            let laid_out = match state {
                ImageState::Ready(_) => self.diagrams.get(layout_key),
                ImageState::Failed(reason) => Some(Err(reason.to_string())),
                ImageState::Pending { .. } => None,
            };
            let panel = |cx: &mut PrepareCx<'_>, height: f32| {
                cx.builder.back(
                    Instance::quad(
                        Rect::new(SIDE, panel_top, column, height),
                        Paint::indexed(PANEL),
                    )
                    .radius(10.0),
                );
            };
            let tag = |cx: &mut PrepareCx<'_>| {
                put(
                    self,
                    cx,
                    &format!("mermaid  {label}"),
                    self.styles.dim,
                    Point::new(SIDE + 12.0, panel_top + 6.0),
                    Some(column - 24.0),
                );
            };
            let diagram = match laid_out {
                None => {
                    // the size is not known yet: a guess, and a re-prepare
                    // when the layout lands
                    self.store.watch(layout_key);
                    self.live
                        .ids
                        .lock()
                        .entry(layout_key)
                        .or_default()
                        .push(row.id);
                    panel(cx, 150.0);
                    tag(cx);
                    return panel_top + 150.0 + 12.0;
                }
                Some(Ok(diagram)) => diagram,
                Some(Err(reason)) => {
                    // the product shows the source and the reason
                    let (excerpt, cut) = diagram::excerpt(source);
                    let lines: Vec<&str> = excerpt.lines().collect();
                    let height = header
                        + 26.0
                        + lines.len() as f32 * 17.0
                        + if cut { 17.0 } else { 0.0 }
                        + 12.0;
                    panel(cx, height);
                    tag(cx);
                    put(
                        self,
                        cx,
                        &format!("The diagram could not be drawn: {reason}"),
                        self.styles.body,
                        Point::new(SIDE + 12.0, panel_top + header),
                        Some(column - 24.0),
                    );
                    for (n, line) in lines.iter().enumerate() {
                        put(
                            self,
                            cx,
                            line,
                            self.styles.mono,
                            Point::new(SIDE + 12.0, panel_top + header + 26.0 + n as f32 * 17.0),
                            None,
                        );
                    }
                    return panel_top + height + 12.0;
                }
            };
            let (w, h) = diagram.size();
            // scaled to fit the column, never below three quarters
            let inner = column - 24.0;
            let fit = (inner / w).clamp(0.75, 1.0);
            let factor = cx.scale.0;
            let per_unit = fit * factor;
            let grid = diagram.grid(per_unit);
            let height = header + h * fit + 12.0;
            panel(cx, height);
            tag(cx);
            let dark = self.is_dark();
            let colors = [diagram::Colors::light(), diagram::Colors::dark()];
            let tile_key = |dark: bool, col: u32, row: u32| {
                key.derive(&[
                    colors[usize::from(dark)].id(),
                    u64::from(per_unit.to_bits()),
                    u64::from(col),
                    u64::from(row),
                ])
            };
            let origin = Point::new(SIDE + 12.0, panel_top + header);
            let style = ImageStyle {
                lazy: true,
                placeholder: Paint::indexed(PLACEHOLDER),
                // the other theme's tile shows until this one is made
                ..ImageStyle::default()
            };
            for row_n in 0..grid.rows {
                for col in 0..grid.cols {
                    let Some((x, y, tw, th)) = grid.tile(col, row_n) else {
                        continue;
                    };
                    let this = tile_key(dark, col, row_n);
                    let (diagrams, live) = (Arc::clone(&self.diagrams), Arc::clone(&self.live));
                    self.live.timed(|| {
                        self.store.register(this, Some((tw, th)), move |_| {
                            live.tiles.fetch_add(1, Ordering::Relaxed);
                            let themed = diagrams.themed(layout_key, dark)?;
                            pixels(themed.tile(per_unit, col, row_n)?)
                        });
                    });
                    let rect = Rect::new(
                        origin.x + x as f32 / factor,
                        origin.y + y as f32 / factor,
                        tw as f32 / factor,
                        th as f32 / factor,
                    );
                    let style = ImageStyle {
                        fallback: tile_key(!dark, col, row_n),
                        ..style
                    };
                    self.live
                        .timed(|| place_image_with(cx.builder, rect, this, &self.store, &style));
                }
            }
            panel_top + height + 12.0
        }
    }

    impl Prepare for DemoPrepare {
        type Row = DemoRow;

        fn estimate(&self, row: &DemoRow, width: f32) -> f32 {
            let column = Self::column(width);
            match &row.0.kind {
                Kind::Heading(_) => 56.0,
                Kind::Text(text) => (text.len() as f32 / (column / 7.2)).ceil() * 20.0 + 16.0,
                Kind::Picture { size, .. } => {
                    picture_size(
                        decode::target_size(size.0, size.1, decode::Target::default()),
                        column,
                    )
                    .1 + 40.0
                }
                Kind::Svg { source } => {
                    svg::size_hint(source).map_or(150.0, |l| svg::display_size(l, column).1 + 40.0)
                }
                Kind::Diagram { .. } => 200.0,
            }
        }

        fn prepare(&self, row: &DemoRow, cx: &mut PrepareCx<'_>) -> Prepared {
            let column = Self::column(cx.width);
            let data = &*row.0;
            let height = match &data.kind {
                Kind::Heading(text) => {
                    28.0 + put(
                        self,
                        cx,
                        text,
                        self.styles.heading,
                        Point::new(SIDE, 24.0),
                        Some(column),
                    ) + 6.0
                }
                Kind::Text(text) => {
                    put(
                        self,
                        cx,
                        text,
                        self.styles.body,
                        Point::new(SIDE, 8.0),
                        Some(column),
                    ) + 16.0
                }
                Kind::Picture { label, bytes, size } => {
                    self.picture(cx, data, (label, bytes, *size))
                }
                Kind::Svg { source } => self.svg(cx, source),
                Kind::Diagram { label, source } => self.diagram(cx, data, (label, source)),
            }
            .ceil();
            let chunk = cx.builder.finish(Size::new(cx.width, height), cx.arena);
            Prepared { height, chunk }
        }
    }

    // ---- the application ----

    fn make_theme(context: &Context, dark: bool) -> Theme {
        let mut theme = if dark {
            Theme::dark(&*context.shaper)
        } else {
            Theme::light(&*context.shaper)
        };
        let (placeholder, panel) = if dark {
            (0x2c3036ff, 0x23262bff)
        } else {
            (0xe3e6ebff, 0xeceef2ff)
        };
        theme
            .palette
            .set(PaletteIndex(PLACEHOLDER), Rgba::hex(placeholder));
        theme.palette.set(PaletteIndex(PANEL), Rgba::hex(panel));
        theme
    }

    /// One moment to capture: where to scroll, and in which theme.
    struct Shot {
        name: &'static str,
        row: u64,
        /// Scroll on by this many points after the first settle.
        then: f32,
        dark: bool,
    }

    const SHOTS: [Shot; 11] = [
        Shot {
            name: "00-light-top",
            row: 1,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "01-light-png-jpeg",
            row: 3,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "02-light-big-and-tall",
            row: 8,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "03-light-failed-and-svg",
            row: 10,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "04-light-diagrams",
            row: 16,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "05-light-large-top",
            row: 20,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "06-light-large-middle",
            row: 20,
            then: 1700.0,
            dark: false,
        },
        Shot {
            name: "07-light-broken-diagram",
            row: 21,
            then: 0.0,
            dark: false,
        },
        Shot {
            name: "08-dark-diagrams",
            row: 16,
            then: 0.0,
            dark: true,
        },
        Shot {
            name: "09-dark-large",
            row: 20,
            then: 1700.0,
            dark: true,
        },
        Shot {
            name: "10-dark-png-jpeg",
            row: 3,
            then: 0.0,
            dark: true,
        },
    ];

    /// A phase that scrolls through the feed and is measured.
    struct Phase {
        name: &'static str,
        seconds: f64,
        speed: f32,
        dark: bool,
        /// Budgets for the phase, in bytes, when it squeezes them.
        squeeze: Option<usize>,
    }

    const PHASES: [Phase; 4] = [
        Phase {
            name: "scroll-light",
            seconds: 4.0,
            speed: 1800.0,
            dark: false,
            squeeze: None,
        },
        Phase {
            name: "scroll-dark",
            seconds: 4.0,
            speed: 1800.0,
            dark: true,
            squeeze: None,
        },
        Phase {
            name: "squeezed-6MiB",
            seconds: 5.0,
            speed: 2600.0,
            dark: true,
            squeeze: Some(6 << 20),
        },
        Phase {
            name: "idle",
            seconds: 1.0,
            speed: 0.0,
            dark: true,
            squeeze: None,
        },
    ];

    #[derive(Default)]
    struct Samples {
        cpu: Vec<u64>,
        allocs: Vec<u64>,
        render_images: Vec<u64>,
        missed: u32,
        frames: u32,
    }

    fn percentile(v: &mut [u64], p: usize) -> u64 {
        if v.is_empty() {
            return 0;
        }
        v.sort_unstable();
        v[(v.len() - 1) * p / 100]
    }

    /// Counters at the start of a phase.
    #[derive(Copy, Clone, Default)]
    struct Marks {
        pictures: u64,
        svgs: u64,
        tiles: u64,
        layouts: u64,
        evictions: u64,
        uploads: u64,
        frames: u64,
    }

    enum Stage {
        Boot {
            stable: u32,
        },
        Shot {
            index: usize,
            stable: u32,
            moved: bool,
        },
        Phase {
            index: usize,
        },
        Done,
    }

    struct Auto {
        shots: bool,
        stage: Stage,
        started: Option<ev_host::Time>,
        last: Option<ev_host::Time>,
        samples: Samples,
        marks: Marks,
        report: Vec<String>,
        skip: bool,
    }

    /// Frames in a row with nothing pending before a capture.
    const SETTLED: u32 = 12;

    pub struct Demo {
        view: SurfaceView<Rows, DemoPrepare>,
        prepare: Arc<DemoPrepare>,
        store: ImageStore,
        rows: Vec<DemoRow>,
        themes: [Theme; 2],
        dark: bool,
        seen: u64,
        live: Arc<Live>,
        auto: Option<Auto>,
        sink: Option<Box<dyn FnMut(u64, &Capture)>>,
        allocs_before: u64,
        previous_start: Option<ev_host::Time>,
        wakes: u64,
    }

    impl Demo {
        fn new(cx: &Context, store: ImageStore, auto: Option<Auto>) -> Self {
            let live = Arc::new(Live::default());
            let _ = live.ui.set(std::thread::current().id());
            let prepare = Arc::new(DemoPrepare {
                store: store.clone(),
                shapes: Arc::clone(&cx.shapes),
                styles: Styles::new(&*cx.shaper),
                dark: AtomicBool::new(false),
                diagrams: Arc::new(Diagrams::default()),
                live: Arc::clone(&live),
            });
            let rows = rows(&live);
            let list = Rows(Arc::new(rows.clone()));
            let mut surface = Surface::new(Arc::clone(&prepare), &cx.pool);
            surface.set_rows(
                list.clone(),
                &[Change {
                    old: 0..0,
                    new: 0..list.len(),
                }],
            );
            surface.scroll_to_top();
            let mut view = SurfaceView::new(Id::new("feed"), surface);
            view.set_line_height(40.0);
            Self {
                view,
                prepare,
                store,
                rows,
                themes: [make_theme(cx, false), make_theme(cx, true)],
                dark: false,
                seen: 0,
                live,
                auto,
                sink: None,
                allocs_before: 0,
                previous_start: None,
                wakes: 0,
            }
        }

        /// Prepares the rows in `ids` again, as their revisions rise.
        fn bump(&mut self, ids: &[u64]) {
            let mut changes = Vec::new();
            for &id in ids {
                let at = usize::try_from(id - 1).unwrap_or(usize::MAX);
                let Some(old) = self.rows.get(at) else {
                    continue;
                };
                let data = &old.0;
                self.rows[at] = DemoRow(Arc::new(RowData {
                    id: data.id,
                    rev: data.rev + 1,
                    kind: data.kind.clone(),
                }));
                changes.push(Change {
                    old: at..at + 1,
                    new: at..at + 1,
                });
            }
            if !changes.is_empty() {
                let list = Rows(Arc::new(self.rows.clone()));
                self.view.surface_mut().set_rows(list, &changes);
            }
        }

        fn set_dark(&mut self, ui: &mut Ui, dark: bool) {
            if self.dark == dark {
                return;
            }
            self.dark = dark;
            self.prepare.dark.store(dark, Ordering::Relaxed);
            ui.set_palette(self.themes[usize::from(dark)].palette.clone());
            // the diagrams rasterize again in the new colors; the old tiles
            // keep showing until the new ones are ready
            let ids: Vec<u64> = self
                .rows
                .iter()
                .filter(|r| matches!(r.0.kind, Kind::Diagram { .. }))
                .map(|r| r.0.id)
                .collect();
            self.bump(&ids);
        }

        fn settled(&self) -> bool {
            let stats = self.store.stats();
            stats.pending == 0
                && self
                    .view
                    .layout()
                    .is_some_and(|l| l.placeholders == 0 && !l.needs_frame)
        }

        fn frame_cost(&mut self, ui: &Ui) -> Option<(u64, u64, u64, u64)> {
            let now = ev_gauge::alloc::thread_counts().0;
            let allocs = now - self.allocs_before;
            let start = ui.frame_time().now;
            let interval = self
                .previous_start
                .map_or(0, |p| start.since(p).as_nanos() as u64);
            self.previous_start = Some(start);
            self.allocs_before = now;
            let stats = ui.stats();
            if stats.frames == 0 {
                return None;
            }
            let p = &stats.phases;
            let cpu = p.input + p.build + p.layout + p.hash + p.paint;
            Some((cpu, allocs, interval, stats.render.image_nanos))
        }
    }

    impl Auto {
        fn new(shots: bool) -> Self {
            Self {
                shots,
                stage: Stage::Boot { stable: 0 },
                started: None,
                last: None,
                samples: Samples::default(),
                marks: Marks::default(),
                report: Vec::new(),
                skip: false,
            }
        }

        fn marks(demo: &Demo, frames: u64) -> Marks {
            let stats = demo.store.stats();
            Marks {
                pictures: demo.live.pictures.load(Ordering::Relaxed),
                svgs: demo.live.svgs.load(Ordering::Relaxed),
                tiles: demo.live.tiles.load(Ordering::Relaxed),
                layouts: demo.live.layouts.load(Ordering::Relaxed),
                evictions: stats.evictions,
                uploads: stats.uploads,
                frames,
            }
        }

        fn begin_phase(&mut self, demo: &mut Demo, ui: &mut Ui, index: usize) {
            let phase = &PHASES[index];
            demo.set_dark(ui, phase.dark);
            if let Some(bytes) = phase.squeeze {
                demo.store.set_budgets(Budgets {
                    decoded: bytes,
                    textures: bytes,
                });
            }
            demo.view.surface_mut().scroll_to_top();
            self.samples = Samples {
                cpu: Vec::with_capacity(4096),
                allocs: Vec::with_capacity(4096),
                render_images: Vec::with_capacity(4096),
                ..Samples::default()
            };
            self.started = Some(ui.frame_time().now);
            self.last = self.started;
            self.marks = Self::marks(demo, ui.stats().frames);
            if index == 0 {
                let m = self.marks;
                self.report.push(format!(
                    "boot+shots     frames {:>4}  pictures {}  svgs {}  layouts {}  tiles {}  evicted {}",
                    m.frames, m.pictures, m.svgs, m.layouts, m.tiles, m.evictions
                ));
            }
            demo.live.longest_call.store(0, Ordering::Relaxed);
            self.skip = true;
        }

        fn end_phase(&mut self, demo: &mut Demo, ui: &Ui, index: usize) {
            let phase = &PHASES[index];
            let now = Self::marks(demo, ui.stats().frames);
            let was = self.marks;
            let stats = demo.store.stats();
            let budgets = demo.store.budgets();
            let s = &mut self.samples;
            let longest = demo.live.longest_call.load(Ordering::Relaxed);
            let render = s.render_images.iter().copied().max().unwrap_or(0) / 1000;
            let mib = |b: usize| b as f64 / (1 << 20) as f64;
            let line = if phase.name == "idle" {
                format!(
                    "{:<14} frames drawn {}",
                    phase.name,
                    now.frames.saturating_sub(was.frames + 1)
                )
            } else {
                format!(
                    "{:<14} frames {:>4}  missed {:>3}  ui cpu us p50/p95/max {}/{}/{}  allocs p50/max {}/{}  \
                     pictures {}  svgs {}  layouts {}  tiles {}  evicted {}  reuploaded {}  \
                     textures {:.1}/{:.0} MiB  decoded {:.1}/{:.0} MiB  \
                     longest image call: prepare+wake {} ns, render {} us",
                    phase.name,
                    s.frames,
                    s.missed,
                    percentile(&mut s.cpu, 50) / 1000,
                    percentile(&mut s.cpu, 95) / 1000,
                    percentile(&mut s.cpu, 100) / 1000,
                    percentile(&mut s.allocs, 50),
                    percentile(&mut s.allocs, 100),
                    now.pictures - was.pictures,
                    now.svgs - was.svgs,
                    now.layouts - was.layouts,
                    now.tiles - was.tiles,
                    now.evictions - was.evictions,
                    now.uploads - was.uploads,
                    mib(stats.texture_bytes),
                    mib(budgets.textures),
                    mib(stats.decoded_bytes),
                    mib(budgets.decoded),
                    longest,
                    render,
                )
            };
            self.report.push(line);
            if phase.squeeze.is_some() {
                demo.store.set_budgets(Budgets::default());
            }
        }

        fn finish(&self, demo: &Demo) -> ! {
            println!("ev-ui images_demo --auto report");
            for line in &self.report {
                println!("{line}");
            }
            let stats = demo.store.stats();
            println!(
                "totals: pictures decoded {}  svgs {}  layouts {}  tiles {}  store loads {}  failures {}  \
                 uploads {}  evictions {}  live textures {} ({:.1} MiB)",
                demo.live.pictures.load(Ordering::Relaxed),
                demo.live.svgs.load(Ordering::Relaxed),
                demo.live.layouts.load(Ordering::Relaxed),
                demo.live.tiles.load(Ordering::Relaxed),
                stats.loads,
                stats.load_failures,
                stats.uploads,
                stats.evictions,
                stats.live_images,
                stats.live_bytes as f64 / (1 << 20) as f64,
            );
            println!(
                "worker time in loaders {:.0} ms; longest image call on the UI thread {} ns; wakes {}",
                stats.load_time.as_secs_f64() * 1e3,
                demo.live.longest_call.load(Ordering::Relaxed),
                demo.wakes,
            );
            std::process::exit(0);
        }

        fn frame(&mut self, demo: &mut Demo, ui: &mut Ui) {
            let cost = demo.frame_cost(ui);
            let ft = *ui.frame_time();
            let idle = matches!(self.stage, Stage::Phase { index } if PHASES[index].speed == 0.0);
            if !idle {
                ui.request_frame();
            }
            match self.stage {
                Stage::Boot { stable } => {
                    let ok = ui.stats().frames > 10 && demo.settled();
                    let stable = if ok { stable + 1 } else { 0 };
                    self.stage = if stable >= SETTLED {
                        Stage::Shot {
                            index: 0,
                            stable: 0,
                            moved: false,
                        }
                    } else {
                        Stage::Boot { stable }
                    };
                }
                Stage::Shot {
                    index,
                    stable,
                    moved,
                } => {
                    let shot = &SHOTS[index];
                    if stable == 0 && !moved {
                        demo.set_dark(ui, shot.dark);
                        demo.view.surface_mut().scroll_to(Anchor::Row {
                            id: shot.row,
                            offset: 0.0,
                        });
                    }
                    let ok = demo.settled();
                    let stable = if ok { stable + 1 } else { 0 };
                    if stable < SETTLED {
                        self.stage = Stage::Shot {
                            index,
                            stable,
                            moved,
                        };
                        return;
                    }
                    if shot.then > 0.0 && !moved {
                        demo.view.surface_mut().scroll_by(shot.then);
                        self.stage = Stage::Shot {
                            index,
                            stable: 0,
                            moved: true,
                        };
                        return;
                    }
                    if self.shots {
                        ui.capture(index as u64);
                    }
                    self.stage = if index + 1 == SHOTS.len() {
                        self.begin_phase(demo, ui, 0);
                        Stage::Phase { index: 0 }
                    } else {
                        Stage::Shot {
                            index: index + 1,
                            stable: 0,
                            moved: false,
                        }
                    };
                }
                Stage::Phase { index } => {
                    let phase = &PHASES[index];
                    let now = ft.now;
                    let started = self.started.unwrap_or(now);
                    if !std::mem::take(&mut self.skip) {
                        if let Some((cpu, allocs, interval, image_ns)) = cost {
                            let s = &mut self.samples;
                            s.frames += 1;
                            s.cpu.push(cpu);
                            s.render_images.push(image_ns);
                            // the first two frames of a phase follow a change of rhythm
                            if s.frames > 2 {
                                s.allocs.push(allocs);
                                if phase.speed > 0.0 && interval > ft.interval * 3 / 2 {
                                    s.missed += 1;
                                }
                            }
                        }
                    }
                    if now.since(started).as_secs_f64() >= phase.seconds {
                        self.end_phase(demo, ui, index);
                        if index + 1 == PHASES.len() {
                            self.stage = Stage::Done;
                            self.finish(demo);
                        }
                        self.begin_phase(demo, ui, index + 1);
                        self.stage = Stage::Phase { index: index + 1 };
                        return;
                    }
                    if phase.speed > 0.0 {
                        let dt = now.since(self.last.unwrap_or(now)).as_secs_f64().min(0.05);
                        self.last = Some(now);
                        demo.view
                            .surface_mut()
                            .scroll_by((f64::from(phase.speed) * dt) as f32);
                        // at the end of the feed, back to the top
                        if demo
                            .view
                            .layout()
                            .is_some_and(|l| l.rows_in_view.end >= demo.rows.len())
                        {
                            demo.view.surface_mut().scroll_to_top();
                        }
                    } else {
                        // the idle phase: no frame is requested
                        ui.request_frame_at(started + Duration::from_secs_f64(phase.seconds));
                    }
                }
                Stage::Done => {}
            }
        }
    }

    impl App for Demo {
        fn build(&mut self, ui: &mut Ui) {
            if let Some(mut auto) = self.auto.take() {
                auto.frame(self, ui);
                self.auto = Some(auto);
            }
            let column = Style::column().grow();
            let view = &mut self.view;
            ui.container(Id::new("root"), &column, |ui| {
                view.declare_sized(ui, Sizing::GROW, Sizing::GROW);
            });
        }

        fn paint(&mut self, cx: &mut PaintCx) {
            self.view.paint(cx);
        }

        fn wake(&mut self) -> bool {
            self.wakes += 1;
            let generation = self.store.generation();
            let layout_wants = self.view.layout().is_some_and(|l| l.needs_frame);
            if generation == self.seen {
                // the prepare pool's results
                return layout_wants;
            }
            self.seen = generation;
            // the rows that guessed a size and the keys that changed
            let ids = self.live.timed(|| {
                let mut changed = Vec::new();
                self.store.drain_changed(&mut changed);
                let mut table = self.live.ids.lock();
                let mut ids = Vec::new();
                for key in changed {
                    ids.extend(table.remove(&key).unwrap_or_default());
                }
                ids
            });
            self.bump(&ids);
            true
        }

        fn event(&mut self, _cx: &mut EventCx, _target: Option<Id>, _event: &Event) {}

        fn command(&mut self, _cx: &mut EventCx, _command: Command) {}

        fn captured(&mut self, tag: u64, capture: &Capture) {
            if let Some(sink) = &mut self.sink {
                sink(tag, capture);
            }
        }
    }

    fn write_png(dir: &std::path::Path, name: &str, capture: &Capture) -> std::io::Result<()> {
        let file = std::fs::File::create(dir.join(format!("{name}.png")))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), capture.width, capture.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        // the pixels are BGRA with an opaque alpha
        let (pixels, _) = capture.bgra.as_chunks::<4>();
        let rgba: Vec<u8> = pixels
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], 255])
            .collect();
        let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
        writer
            .write_image_data(&rgba)
            .map_err(std::io::Error::other)
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let auto = args.iter().any(|a| a == "--auto");
        let shots = args
            .iter()
            .position(|a| a == "--screenshot")
            .and_then(|i| args.get(i + 1))
            .map(std::path::PathBuf::from);
        if let Some(dir) = &shots
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            eprintln!("images_demo: cannot create {}: {e}", dir.display());
            std::process::exit(2);
        }
        let options = WindowOptions {
            title: "ev-ui images demo".into(),
            size: (1400.0, 900.0),
            ..WindowOptions::default()
        };
        let screenshots = shots.is_some();
        ev_ui::run(
            move |cx| {
                let store = ImageStore::process();
                let mut demo = Demo::new(cx, store, auto.then(|| Auto::new(screenshots)));
                if let Some(dir) = shots {
                    demo.sink = Some(Box::new(move |tag, capture| {
                        let name = SHOTS.get(tag as usize).map_or("shot", |s| s.name);
                        if let Err(e) = write_png(&dir, name, capture) {
                            eprintln!("images_demo: cannot write {name}: {e}");
                        }
                    }));
                }
                demo
            },
            options,
            |cx| make_theme(cx, false),
        )
    }
}
