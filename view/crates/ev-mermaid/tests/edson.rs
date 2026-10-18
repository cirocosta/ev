//! edson's examples as oracles. tests/edson holds each example's Mermaid
//! source and the SVG edson draws from it. Font metrics and spacing
//! differ, so the checks compare what the drawings say rather than their
//! coordinates: the same nodes, labels, and edges; nodes in the same
//! ranks and the ranks in the same order; the same participants in the
//! same order; messages between the same participants in the same order;
//! and activations over the same messages.

use std::collections::BTreeMap;

use ev_mermaid::{FixedWidth, Font, Item, Paint, Role, Scene, Seg};

/// Text drawn at a fixed advance of 0.6 em, as edson measures it.
const MEASURE: FixedWidth = FixedWidth(0.6);

/// An SVG element: its name, attributes, and text.
#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: BTreeMap<String, String>,
    text: String,
}

impl Element {
    fn num(&self, key: &str) -> f32 {
        self.attrs
            .get(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or_default()
    }

    fn class(&self) -> &str {
        self.attrs.get("class").map_or("", String::as_str)
    }
}

/// The elements of an SVG, in document order; a text element's tspans
/// are joined into its text with newlines.
fn elements(svg: &str) -> Vec<Element> {
    let mut out: Vec<Element> = Vec::new();
    let mut rest = svg;
    let mut in_text = false;
    while let Some(start) = rest.find('<') {
        let chunk = &rest[..start];
        if in_text && !chunk.trim().is_empty() {
            let text = &mut out.last_mut().expect("a text element").text;
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&chunk.replace("&amp;", "&").replace("&lt;", "<"));
        }
        let end = rest[start..].find('>').expect("a closed tag") + start;
        let tag = &rest[start + 1..end];
        rest = &rest[end + 1..];
        if tag.starts_with('/') {
            if tag == "/text" {
                in_text = false;
            }
            continue;
        }
        let name: String = tag.chars().take_while(|c| c.is_alphanumeric()).collect();
        if name == "tspan" {
            continue;
        }
        let mut attrs = BTreeMap::new();
        let mut s = &tag[name.len()..];
        while let Some(eq) = s.find("=\"") {
            let key = s[..eq].trim().to_string();
            let value_end = s[eq + 2..].find('"').expect("a closed attribute") + eq + 2;
            attrs.insert(key, s[eq + 2..value_end].to_string());
            s = &s[value_end + 1..];
        }
        if name == "text" {
            in_text = true;
        }
        out.push(Element {
            name,
            attrs,
            text: String::new(),
        });
    }
    out
}

fn render(source: &str) -> Scene {
    ev_mermaid::render(source, &MEASURE).expect("renders")
}

fn example(kind: &str, name: &str) -> (String, String) {
    let dir = format!("{}/tests/edson/{kind}", env!("CARGO_MANIFEST_DIR"));
    let read = |ext: &str| {
        std::fs::read_to_string(format!("{dir}/{name}.{ext}")).expect("reads the example")
    };
    (read("mmd"), read("svg"))
}

fn names(kind: &str) -> Vec<String> {
    let dir = format!("{}/tests/edson/{kind}", env!("CARGO_MANIFEST_DIR"));
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("reads the examples")
        .filter_map(|e| {
            let path = e.ok()?.path();
            let stem = path.file_stem()?.to_string_lossy().into_owned();
            (path.extension()? == "mmd").then_some(stem)
        })
        .collect();
    names.sort();
    names
}

/// Words, with fragment keywords, brackets, and message numbers left out:
/// edson writes `1. GET` and `else Miss` where Pele draws a badge and
/// `[Miss]`.
fn words<'a>(texts: impl Iterator<Item = &'a str>) -> Vec<String> {
    const KEYWORDS: [&str; 10] = [
        "loop", "alt", "opt", "par", "critical", "break", "else", "and", "option", "rect",
    ];
    let mut out: Vec<String> = texts
        .flat_map(str::split_whitespace)
        .map(|w| w.trim_matches(['[', ']']).to_string())
        .filter(|w| {
            !w.is_empty()
                && !KEYWORDS.contains(&w.as_str())
                && !w.trim_end_matches('.').chars().all(|c| c.is_ascii_digit())
        })
        .collect();
    out.sort();
    out
}

/// Text items of one font size, as (text, x, y).
fn texts_of(scene: &Scene, size: f32, role: Role) -> Vec<(String, f32, f32)> {
    scene
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text {
                text,
                x,
                y,
                font: Font { size: s, .. },
                role: r,
                ..
            } if (*s - size).abs() < 0.01 && *r == role => Some((text.clone(), *x, *y)),
            _ => None,
        })
        .collect()
}

fn flow_axis(source: &str) -> (bool, f32) {
    let dir = source.split_whitespace().nth(1).unwrap_or("TD");
    match dir {
        "LR" => (true, 1.),
        "RL" => (true, -1.),
        "BT" => (false, -1.),
        _ => (false, 1.),
    }
}

#[test]
fn flowcharts_say_what_edson_says() {
    for name in names("flowchart") {
        let (source, svg) = example("flowchart", &name);
        let golden = elements(&svg);
        let scene = render(&source);
        let (across, sign) = flow_axis(&source);
        let along = |x: f32, y: f32| sign * if across { x } else { y };

        // nodes, by label: where each sits along the flow.
        let want: BTreeMap<String, f32> = golden
            .iter()
            .filter(|e| e.name == "text" && e.class() == "node-label")
            .map(|e| (e.text.clone(), along(e.num("x"), e.num("y"))))
            .collect();
        let got: BTreeMap<String, f32> = texts_of(&scene, 14., Role::Text)
            .into_iter()
            .map(|(t, x, y)| (t, along(x, y)))
            .collect();
        assert_eq!(
            want.keys().collect::<Vec<_>>(),
            got.keys().collect::<Vec<_>>(),
            "{name}: nodes"
        );
        for (a, wa) in &want {
            for (b, wb) in &want {
                let (ga, gb) = (got[a], got[b]);
                if (wa - wb).abs() < 1. {
                    assert!((ga - gb).abs() < 40., "{name}: {a} and {b} share a rank");
                } else if wa < wb {
                    assert!(ga < gb, "{name}: {a} comes before {b} along the flow");
                }
            }
        }

        // edge labels, and one line per edge.
        let mut want_labels: Vec<_> = golden
            .iter()
            .filter(|e| e.name == "text" && e.class() == "edge-label")
            .map(|e| e.text.clone())
            .filter(|t| !t.is_empty())
            .collect();
        let mut got_labels: Vec<_> = texts_of(&scene, 12., Role::Text)
            .into_iter()
            .map(|(t, ..)| t)
            .collect();
        want_labels.sort();
        got_labels.sort();
        assert_eq!(want_labels, got_labels, "{name}: edge labels");
        let want_edges = golden
            .iter()
            .filter(|e| e.class().split_whitespace().any(|c| c == "connection"))
            .count();
        let got_edges = scene
            .items
            .iter()
            .filter(|item| {
                matches!(item, Item::Path { segs, fill: None, stroke: Some(s) }
                    if s.role == Role::Line && segs.iter().filter(|g| matches!(g, Seg::Move(_))).count() == 1)
            })
            .count();
        assert_eq!(want_edges, got_edges, "{name}: edges");
    }
}

/// What a sequence diagram says: its participants in order, its messages
/// in order as (from, to) participant indices, its words, how many notes
/// and fragments it has, and which messages each activation spans.
#[derive(Debug, PartialEq)]
struct Says {
    participants: Vec<String>,
    messages: Vec<(usize, usize)>,
    words: Vec<String>,
    notes: usize,
    fragments: usize,
    activations: Vec<(usize, Vec<usize>)>,
}

fn nearest(xs: &[f32], x: f32) -> usize {
    xs.iter()
        .enumerate()
        .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
        .map_or(0, |(i, _)| i)
}

/// The messages each activation spans, as indices into `ys`. A message at
/// its top edge is left out: after a message, `activate` starts at that
/// message in Pele and Mermaid, but a row later in edson.
fn spans(acts: &[(f32, f32, f32)], xs: &[f32], ys: &[f32]) -> Vec<(usize, Vec<usize>)> {
    let mut out: Vec<(usize, Vec<usize>)> = acts
        .iter()
        .map(|&(x, y0, y1)| {
            let covered = ys
                .iter()
                .enumerate()
                .filter(|&(_, &y)| y > y0 + 0.5 && y <= y1 + 0.5)
                .map(|(i, _)| i)
                .collect();
            (nearest(xs, x), covered)
        })
        .collect();
    out.sort();
    out
}

fn golden_says(svg: &str) -> Says {
    let els = elements(svg);
    let mut participants = Vec::new();
    let mut xs = Vec::new();
    for (i, e) in els.iter().enumerate() {
        if e.class() == "lifeline" {
            xs.push(e.num("x1"));
            let label = els[i..].iter().find(|t| t.name == "text").expect("a label");
            participants.push(label.text.clone());
        }
    }
    let mut lines: Vec<(f32, usize, usize)> = Vec::new();
    for e in els.iter().filter(|e| e.class().starts_with("message")) {
        let d: Vec<f32> = e.attrs["d"]
            .split_whitespace()
            .filter_map(|t| t.parse().ok())
            .collect();
        let (x1, y) = (d[0], d[1]);
        // a self message runs out and back: "M x y h r v 24 h -r".
        let x2 = if e.attrs["d"].contains(" h ") {
            x1
        } else {
            d[2]
        };
        lines.push((y, nearest(&xs, x1), nearest(&xs, x2)));
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    let ys: Vec<f32> = lines.iter().map(|l| l.0).collect();
    let acts: Vec<(f32, f32, f32)> = els
        .iter()
        .filter(|e| e.class() == "activation")
        .map(|e| {
            (
                e.num("x") + e.num("width") / 2.,
                e.num("y"),
                e.num("y") + e.num("height"),
            )
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    let texts = els
        .iter()
        .filter(|e| e.name == "text")
        // participants are drawn twice; count each once.
        .filter(|e| !participants.contains(&e.text) || seen.insert(e.text.clone()))
        .map(|e| e.text.as_str());
    Says {
        participants: participants.clone(),
        messages: lines.iter().map(|l| (l.1, l.2)).collect(),
        words: words(texts),
        notes: els.iter().filter(|e| e.class() == "note").count(),
        fragments: els
            .iter()
            .filter(|e| e.class() == "fragment" && e.name == "rect")
            .count(),
        activations: spans(&acts, &xs, &ys),
    }
}

fn scene_says(scene: &Scene) -> Says {
    let mut lifelines: Vec<f32> = Vec::new();
    let mut lines: Vec<(f32, f32, f32)> = Vec::new();
    let mut acts = Vec::new();
    let mut notes = 0;
    let mut fragments = 0;
    for item in &scene.items {
        match item {
            Item::Path {
                segs,
                fill: None,
                stroke: Some(s),
            } => {
                let (Some(Seg::Move(a)), Some(last)) = (segs.first(), segs.last()) else {
                    continue;
                };
                let end = match last {
                    Seg::Line(p) | Seg::Cubic(_, _, p) | Seg::Move(p) => *p,
                    Seg::Close => *a,
                };
                if s.role == Role::Border
                    && segs.len() == 2
                    && (a.x - end.x).abs() < 0.01
                    && end.y - a.y > 40.
                {
                    lifelines.push(a.x);
                } else if s.role == Role::Line && (segs.len() == 2 || segs.len() == 6) {
                    lines.push((a.y, a.x, if segs.len() == 6 { a.x } else { end.x }));
                }
            }
            Item::Rect {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                radius,
            } => {
                let role = fill.map(|p: Paint| (p.role, p.alpha));
                if role == Some((Role::Surface, 1.))
                    && (*w - 10.).abs() < 0.01
                    && (*radius - 2.).abs() < 0.01
                {
                    acts.push((x + w / 2., *y, y + h));
                } else if role == Some((Role::SurfaceAlt, 1.)) && stroke.is_some() {
                    notes += 1;
                } else if fill.is_none() && stroke.is_some() {
                    fragments += 1;
                }
            }
            _ => {}
        }
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    let ys: Vec<f32> = lines.iter().map(|l| l.0).collect();
    // participants: the labels on the top row, by lifeline.
    let mut participants: Vec<(f32, String)> = Vec::new();
    let mut tops: BTreeMap<usize, (f32, String)> = BTreeMap::new();
    for (text, x, y) in texts_of(scene, 14., Role::Text) {
        let i = nearest(&lifelines, x);
        if (lifelines[i] - x).abs() < 0.5 && tops.get(&i).is_none_or(|t| y < t.0) {
            tops.insert(i, (y, text));
        }
    }
    for (i, (_, text)) in tops {
        participants.push((lifelines[i], text));
    }
    participants.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = std::collections::HashSet::new();
    let names: Vec<String> = participants.iter().map(|p| p.1.clone()).collect();
    let texts: Vec<String> = scene
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Text { text, font, .. } if font.size > 10.5 => Some(text.clone()),
            _ => None,
        })
        .filter(|t| !names.contains(t) || seen.insert(t.clone()))
        .collect();
    Says {
        participants: names,
        messages: lines
            .iter()
            .map(|l| (nearest(&lifelines, l.1), nearest(&lifelines, l.2)))
            .collect(),
        words: words(texts.iter().map(String::as_str)),
        notes,
        fragments,
        activations: spans(&acts, &lifelines, &ys),
    }
}

#[test]
fn sequence_diagrams_say_what_edson_says() {
    for name in names("sequence") {
        let (source, svg) = example("sequence", &name);
        let want = golden_says(&svg);
        let got = scene_says(&render(&source));
        assert_eq!(got, want, "{name}");
    }
}
