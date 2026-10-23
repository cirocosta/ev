//! What a diagram draws: rectangles, paths, and lines of text, in
//! diagram units, with colors named by role so that the window picks
//! them from its theme.

/// A color by what it is for. The names follow Pele's theme tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// The diagram's background; also the patch behind edge labels.
    Canvas,
    /// Node titles and message text.
    Text,
    /// Labels that recede: group titles, edge labels' patches, numbers.
    Muted,
    /// Edges, arrowheads, lifelines' messages.
    Line,
    /// The fill of nodes and participants.
    Surface,
    /// The fill of groups, notes, and activations.
    SurfaceAlt,
    /// Hairline outlines of nodes and groups.
    Border,
    /// Event-modeling commands.
    Command,
    /// Event-modeling events.
    Event,
    /// Event-modeling read models.
    ReadModel,
    /// Event-modeling processors.
    Processor,
    /// Scheduled work.
    Task,
    /// Work in progress.
    TaskActive,
    /// Completed work.
    TaskDone,
    /// Critical work.
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paint {
    pub role: Role,
    pub alpha: f32,
}

impl Paint {
    pub fn solid(role: Role) -> Self {
        Self { role, alpha: 1. }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    pub role: Role,
    pub width: f32,
    /// Dash and gap lengths, if dashed.
    pub dash: Option<(f32, f32)>,
}

impl Stroke {
    pub fn solid(role: Role, width: f32) -> Self {
        Self {
            role,
            width,
            dash: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[allow(clippy::cast_possible_truncation)] // layout works in f64, the scene in f32
pub fn pt(x: f64, y: f64) -> Point {
    Point {
        x: x as f32,
        y: y as f32,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seg {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Font {
    pub size: f32,
    pub weight: Weight,
    pub mono: bool,
    pub italic: bool,
}

impl Font {
    pub const fn sans(size: f32, weight: Weight) -> Self {
        Self {
            size,
            weight,
            mono: false,
            italic: false,
        }
    }

    /// The height of one line of text in this font.
    pub fn line_height(self) -> f32 {
        (self.size * LINE_HEIGHT).round()
    }
}

/// Lines of a label sit this many times the font size apart.
pub const LINE_HEIGHT: f32 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Middle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: Option<Paint>,
        stroke: Option<Stroke>,
    },
    Path {
        segs: Vec<Seg>,
        fill: Option<Paint>,
        stroke: Option<Stroke>,
    },
    /// One line of text: `x` is its start or middle, and `y` the middle of
    /// its line box.
    Text {
        x: f32,
        y: f32,
        text: String,
        font: Font,
        role: Role,
        anchor: Anchor,
    },
}

/// A laid out diagram.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Scene {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Item>,
}

impl Scene {
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.items.iter().filter_map(|item| match item {
            Item::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }
}

/// Measures text as the window will draw it.
pub trait Measure {
    fn width(&self, text: &str, font: Font) -> f32;
}

/// A measure that gives every character the same advance, for tests.
#[derive(Debug, Clone, Copy)]
pub struct FixedWidth(pub f32);

impl Measure for FixedWidth {
    #[allow(clippy::cast_precision_loss)] // labels are short
    fn width(&self, text: &str, font: Font) -> f32 {
        text.chars().count() as f32 * self.0 * font.size
    }
}
