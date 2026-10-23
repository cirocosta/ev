//! Bounded UTC Gantt schedules and native scene geometry.
//!
//! Dates use the proleptic Gregorian calendar, in years 0001 through 9999.
//! Numeric date formats support YYYY, YY, M, MM, D, DD, H, HH, m, mm,
//! s, ss and SSS; x and X mean Unix milliseconds and seconds respectively.
//! Brackets escape literal text in numeric formats, for example `[T]`.
//! Time-only charts use 1970-01-01 UTC, not today's date. A task without
//! an explicit start follows the previous task; the first task must name
//! its start. No code reads the wall clock.
//!
//! Default/today CSS markers are omitted. Explicit dated `todayMarker`
//! directives and `vert` tasks draw vertical markers. Click callbacks, links, accessibility metadata and CSS
//! have no visual effect. Front-matter displayMode is not available through
//! the normalized line API: rows stay in source order rather than compacting.
//! Unknown tick interval units (including Mermaid's `1decade`) use automatic
//! ticks; unsupported axis format directives fail rather than mislabel dates.
//! Limits are 500 tasks, 100,000 calendar steps and 256 explicit ticks.
mod calendar;
mod parser;
mod render;
pub use parser::parse;
pub use render::draw;

#[derive(Debug, Clone, PartialEq)]
pub struct Diagram {
    pub title: String,
    pub tasks: Vec<Task>,
    pub axis_format: String,
    pub top_axis: bool,
    pub ticks: Vec<i64>,
    /// An explicitly dated todayMarker, never the current time.
    pub marker: Option<i64>,
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent Mermaid tags may be combined
pub struct Task {
    pub id: String,
    pub label: String,
    pub section: String,
    pub start: i64,
    pub end: i64,
    pub active: bool,
    pub done: bool,
    pub critical: bool,
    pub milestone: bool,
    pub vertical: bool,
}
