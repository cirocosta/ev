//! Versioned data for blank-backed shared canvas scenes.
//!
//! These types describe documents, not live editor state. Owners must validate
//! a document and its preview before accepting it into a session journal.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::Attachment;

pub const CANVAS_SCHEMA: u32 = 1;
pub const CANVAS_MAX_MARKS: usize = 256;
pub const CANVAS_MAX_SEGMENTS: usize = 24_000;
pub const CANVAS_MAX_POINTS: usize = 1_024;
pub const CANVAS_MAX_SCENE_BYTES: usize = 512 << 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasScene {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub revision: u64,
    pub marks: Vec<CanvasMark>,
    pub preview: Attachment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasMark {
    pub id: String,
    pub color: CanvasColor,
    pub mark: CanvasMarkKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasColor {
    Red,
    Blue,
    Yellow,
    Green,
    Black,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasStroke {
    pub start: CanvasPoint,
    pub end: CanvasPoint,
    pub width: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CanvasMarkKind {
    Arrow(CanvasStroke),
    Line(CanvasStroke),
    Rectangle(CanvasStroke),
    Ellipse(CanvasStroke),
    Freehand {
        stroke: CanvasStroke,
        points: Vec<CanvasPoint>,
    },
    Text {
        at: CanvasPoint,
        size: f32,
        body: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasContext {
    pub scene: String,
    pub revision: u64,
    pub selected: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasSave {
    pub operation: String,
    pub expected_revision: u64,
    pub scene: CanvasScene,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasDecisionKind {
    Accept,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasDecision {
    pub operation: String,
    pub proposal: String,
    pub expected_revision: u64,
    pub decision: CanvasDecisionKind,
    pub preview: Option<Attachment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasProposal {
    pub request: String,
    pub scene: String,
    pub revision: u64,
    pub selected: Vec<String>,
    pub additions: Vec<CanvasMark>,
    pub reason: String,
    pub decision: Option<CanvasDecisionKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanvasState {
    pub scenes: Vec<CanvasScene>,
    pub proposals: Vec<CanvasProposal>,
    pub requests: Vec<CanvasRequest>,
    pub saves: Vec<CanvasSave>,
    pub decisions: Vec<CanvasDecision>,
    pub retained_bytes: usize,
}

/// A human request's delivery and origin are retained for replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasRequest {
    pub id: String,
    pub context: CanvasContext,
    pub turn: Option<String>,
    pub active: bool,
    pub discarded: bool,
    pub inherited: bool,
}

impl CanvasState {
    pub fn scene(&self, id: &str, revision: u64) -> Option<&CanvasScene> {
        self.scenes
            .iter()
            .find(|s| s.id == id && s.revision == revision)
    }

    pub fn latest(&self, id: &str) -> Option<&CanvasScene> {
        self.scenes.iter().rev().find(|s| s.id == id)
    }
}

impl CanvasScene {
    /// Checks the document's structural bounds. The owner must independently
    /// verify that the referenced preview exists and matches its metadata.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != CANVAS_SCHEMA {
            return Err("unsupported canvas schema".into());
        }
        if !crate::is_lower_hex(&self.id, 32) || self.revision == 0 {
            return Err("invalid canvas identity or revision".into());
        }
        if self.name.len() > 200
            || self.name.trim().is_empty()
            || self.name.chars().any(char::is_control)
        {
            return Err("invalid canvas name".into());
        }
        if !(1..=2048).contains(&self.width) || !(1..=2048).contains(&self.height) {
            return Err("invalid canvas dimensions".into());
        }
        if self.preview.mime != "image/png"
            || !crate::is_lower_hex(&self.preview.reference, 64)
            || self.preview.width != self.width
            || self.preview.height != self.height
        {
            return Err("invalid canvas preview metadata".into());
        }
        if self.marks.len() > CANVAS_MAX_MARKS {
            return Err("too many canvas marks".into());
        }
        let mut ids = HashSet::new();
        let mut segments = 0usize;
        for mark in &self.marks {
            if !crate::is_lower_hex(&mark.id, 32) || !ids.insert(&mark.id) {
                return Err("invalid or duplicate canvas mark id".into());
            }
            segments += mark.segments(self.width, self.height)?;
            if segments > CANVAS_MAX_SEGMENTS {
                return Err("too many canvas segments".into());
            }
        }
        let encoded = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        if encoded.len() > CANVAS_MAX_SCENE_BYTES {
            return Err("canvas scene is too large".into());
        }
        Ok(())
    }

    /// Derives a new document without changing the original. The caller must
    /// replace the preview and revision before publishing the result.
    pub fn append_additions(&self, additions: &[CanvasMark]) -> Result<Self, String> {
        if additions.len() > CANVAS_MAX_MARKS.saturating_sub(self.marks.len()) {
            return Err("too many canvas marks".into());
        }
        let mut next = self.clone();
        next.marks.extend_from_slice(additions);
        next.validate()?;
        Ok(next)
    }
}

impl CanvasMark {
    // dimensions and validated coordinates are bounded to 2048 pixels.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn segments(&self, width: u32, height: u32) -> Result<usize, String> {
        let point = |p: CanvasPoint| {
            p.x.is_finite()
                && p.y.is_finite()
                && p.x >= 0.
                && p.y >= 0.
                && p.x <= width as f32
                && p.y <= height as f32
        };
        let stroke = |s: CanvasStroke| {
            point(s.start)
                && point(s.end)
                && s.width.is_finite()
                && s.width > 0.
                && s.width <= width.max(height) as f32 * 2.
        };
        let invalid = || "invalid canvas mark geometry".to_string();
        match &self.mark {
            CanvasMarkKind::Arrow(s) | CanvasMarkKind::Line(s) => {
                if !stroke(*s) || (s.end.x - s.start.x).hypot(s.end.y - s.start.y) < 1. {
                    return Err(invalid());
                }
                Ok(if matches!(self.mark, CanvasMarkKind::Arrow(_)) {
                    3
                } else {
                    1
                })
            }
            CanvasMarkKind::Rectangle(s) | CanvasMarkKind::Ellipse(s) => {
                let dx = (s.end.x - s.start.x).abs();
                let dy = (s.end.y - s.start.y).abs();
                if !stroke(*s) || dx < 1. || dy < 1. {
                    return Err(invalid());
                }
                if matches!(self.mark, CanvasMarkKind::Ellipse(_)) {
                    Ok((((dx + dy) as usize) / 2).clamp(48, 512))
                } else {
                    Ok(4)
                }
            }
            CanvasMarkKind::Freehand { stroke: s, points } => {
                if !stroke(*s)
                    || !(2..=CANVAS_MAX_POINTS).contains(&points.len())
                    || !points.iter().copied().all(point)
                {
                    return Err(invalid());
                }
                Ok(points.len() - 1)
            }
            CanvasMarkKind::Text { at, size, body } => {
                if !point(*at)
                    || !size.is_finite()
                    || *size < 1.
                    || *size > 2048.
                    || body.trim().is_empty()
                    || body
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
                    || body.len() > 512
                {
                    return Err(invalid());
                }
                Ok(0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> CanvasScene {
        CanvasScene {
            schema: CANVAS_SCHEMA,
            id: "a".repeat(32),
            name: "drawing".into(),
            width: 100,
            height: 100,
            revision: 1,
            marks: vec![],
            preview: Attachment {
                reference: "b".repeat(64),
                mime: "image/png".into(),
                width: 100,
                height: 100,
                ..Attachment::default()
            },
        }
    }

    fn line() -> CanvasMark {
        CanvasMark {
            id: "c".repeat(32),
            color: CanvasColor::Black,
            mark: CanvasMarkKind::Line(CanvasStroke {
                start: CanvasPoint { x: 1., y: 1. },
                end: CanvasPoint { x: 5., y: 5. },
                width: 2.,
            }),
        }
    }

    #[test]
    fn canvas_scene_roundtrip_and_additions_are_independent() {
        let base = scene();
        let next = base.append_additions(&[line()]).unwrap();
        assert_eq!(base.marks.len(), 0);
        assert_eq!(next.marks.len(), 1);
        let bytes = serde_json::to_vec(&next).unwrap();
        let restored: CanvasScene = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored, next);
        restored.validate().unwrap();
    }

    #[test]
    fn canvas_rejects_unknown_schema_and_fields() {
        let mut bad = scene();
        bad.schema = 2;
        assert!(bad.validate().is_err());
        let mut value = serde_json::to_value(scene()).unwrap();
        value["future"] = true.into();
        assert!(serde_json::from_value::<CanvasScene>(value).is_err());
    }

    #[test]
    fn canvas_rejects_duplicate_ids_and_invalid_geometry() {
        let base = scene();
        assert!(base.append_additions(&[line(), line()]).is_err());
        let mut invalid = line();
        if let CanvasMarkKind::Line(stroke) = &mut invalid.mark {
            stroke.end.x = f32::NAN;
        }
        assert!(base.append_additions(&[invalid]).is_err());
    }

    #[test]
    fn canvas_rejects_invisible_or_unrenderable_labels() {
        let mut mark = line();
        for body in [
            "",
            "   ",
            "hello\nworld",
            "a\0b",
            "a\u{fffe}b",
            "a\u{ffff}b",
        ] {
            mark.mark = CanvasMarkKind::Text {
                at: CanvasPoint { x: 1., y: 1. },
                size: 12.,
                body: body.into(),
            };
            assert!(scene().append_additions(&[mark.clone()]).is_err());
        }
        for size in [0., 0.5, f32::INFINITY, 2049.] {
            mark.mark = CanvasMarkKind::Text {
                at: CanvasPoint { x: 1., y: 1. },
                size,
                body: "visible".into(),
            };
            assert!(scene().append_additions(&[mark.clone()]).is_err());
        }
        let mut bad = scene();
        bad.name = "bad\nname".into();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn canvas_labels_need_semantic_text_not_font_metrics() {
        let label = serde_json::json!({
            "id": "c".repeat(32), "color": "black",
            "mark": {"text": {"at": {"x": 1., "y": 1.}, "size": 1., "body": "MMMMMM"}}
        });
        let mark: CanvasMark = serde_json::from_value(label).expect("text needs no font cache");
        scene().append_additions(&[mark]).unwrap();
    }

    #[test]
    fn canvas_rejects_bad_preview_and_too_many_marks() {
        let mut bad = scene();
        bad.preview.width += 1;
        assert!(bad.validate().is_err());
        bad = scene();
        bad.marks = (0..=CANVAS_MAX_MARKS)
            .map(|i| {
                let mut mark = line();
                mark.id = format!("{i:032x}");
                mark
            })
            .collect();
        assert!(bad.validate().is_err());
    }
}
