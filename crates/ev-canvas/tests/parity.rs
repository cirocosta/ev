//! The canvas against resvg, which it replaces: what both draw must look
//! the same. They differ where an edge crosses a pixel (resvg counts 16
//! samples, the canvas measures the area) and on lines thinner than a
//! pixel, so a few channels may differ a little, and none by much.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ev_canvas::{Color, Renderer, Scene, svg};
use ev_raster::diagram::{self, Colors};
use resvg::{tiny_skia, usvg};

/// A channel may differ by this much.
const WORST: u8 = 96;
/// Channels that differ by more than this are counted.
const NOTABLE: u8 = 24;
/// At most one channel in this many may be notable.
const RARE: usize = 250;

/// The mean difference of a channel that a picture of ordinary shapes
/// may have, out of 255: a lost line or a shifted shape exceeds it.
const MEAN: f64 = 0.75;

/// Checks `canvas` (RGBA rows) against `resvg`; `mean` is the most the
/// channels may differ on average.
fn compare(what: &str, canvas: &[u8], resvg: &[u8], mean: f64) {
    assert_eq!(canvas.len(), resvg.len(), "{what}: sizes");
    let (mut worst, mut notable, mut sum) = (0, 0, 0);
    for (a, b) in canvas.iter().zip(resvg) {
        let d = a.abs_diff(*b);
        worst = worst.max(d);
        notable += usize::from(d > NOTABLE);
        sum += usize::from(d);
    }
    assert!(worst <= WORST, "{what}: a channel differs by {worst}");
    #[allow(clippy::cast_precision_loss)] // a few megabytes
    let average = sum as f64 / canvas.len() as f64;
    assert!(
        average <= mean,
        "{what}: channels differ by {average:.2} on average"
    );
    assert!(
        notable * RARE <= canvas.len(),
        "{what}: {notable} of {} channels differ by more than {NOTABLE}",
        canvas.len()
    );
}

fn canvas(
    renderer: &Renderer,
    tree: &usvg::Tree,
    size: (u32, u32),
    ts: usvg::Transform,
) -> Vec<u8> {
    let mut scene = Scene::new(size.0, size.1, Color::TRANSPARENT);
    svg::draw(&mut scene, tree, ts).unwrap();
    let (texture, _) = renderer.render(&scene).unwrap().finish().unwrap();
    renderer.read(&texture).unwrap()
}

/// Every `.mmd` file under `dir`.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "mmd") {
            out.push(path);
        }
    }
}

#[test]
fn diagram_tiles_look_like_resvgs() {
    let renderer = Renderer::system().unwrap();
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../ev-mermaid/tests"),
        &mut files,
    );
    files.sort();
    let mut tiles = 0;
    for file in &files {
        let Ok(diagram) = diagram::layout(&std::fs::read_to_string(file).unwrap()) else {
            continue;
        };
        let diagram = Arc::new(diagram);
        let themed = diagram.themed(Colors::dark());
        let tree = themed.tree().unwrap();
        // a retina window, a fraction, and one that makes lines thin
        for per_unit in [2.0, 1.3, 0.7] {
            let grid = diagram.grid(per_unit);
            for (col, row) in (0..grid.rows).flat_map(|r| (0..grid.cols).map(move |c| (c, r))) {
                let (x, y, w, h) = grid.tile(col, row).unwrap();
                #[allow(clippy::cast_precision_loss)] // tile origins
                let ts = usvg::Transform::from_row(
                    per_unit,
                    0.0,
                    0.0,
                    per_unit,
                    -(x as f32),
                    -(y as f32),
                );
                let what = format!("{} at {per_unit}, tile {col},{row}", file.display());
                let reference = themed.tile(per_unit, col, row).unwrap();
                compare(
                    &what,
                    &canvas(&renderer, tree, (w, h), ts),
                    &reference.rgba,
                    MEAN,
                );
                tiles += 1;
            }
        }
    }
    assert!(tiles > 100, "only {tiles} tiles: the fixtures moved");
}

/// What diagrams do not use and SVG pictures may: both fill rules,
/// transforms, every join and cap, dashes, quadratics and arcs.
const SHAPES: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="160">
<rect width="240" height="160" fill="#fafaf7"/>
<path d="M20 20h60v60h-60zM35 35h30v30h-30z" fill="#c93b30" fill-rule="evenodd"/>
<path d="M100 20h60v60h-60zM115 35v30h30v-30z" fill="#277d4b" fill-opacity="0.6"/>
<g transform="translate(200 50) rotate(30) skewX(10)">
  <rect x="-20" y="-25" width="40" height="50" rx="8" fill="#2a62c4" stroke="#1f1d1a" stroke-width="3"/>
</g>
<path d="M20 100q30 -30 60 0t60 0" fill="none" stroke="#6b4fb3" stroke-width="5" stroke-linecap="round"/>
<path d="M20 130l25 -15l25 15l25 -15" fill="none" stroke="#a86812" stroke-width="6" stroke-linejoin="miter"/>
<path d="M115 130l25 -15l25 15" fill="none" stroke="#a86812" stroke-width="6" stroke-linejoin="round" stroke-linecap="square"/>
<path d="M20 150h200" stroke="#1f1d1a" stroke-width="2" stroke-dasharray="6 4 1 4" stroke-dashoffset="3"/>
<path d="M180 110a20 12 20 1 0 40 10" fill="#dca55c" stroke="#1f1d1a" stroke-width="0.4"/>
<circle cx="200" cy="140" r="9" fill="none" stroke="#c93b30" stroke-width="1.5" stroke-dasharray="3 2"/>
</svg>"##;

/// Squares nested `depth` deep in one path, so the middle is wound
/// `depth` times: all one way, or every other one reversed so that the
/// sums cancel on the way in.
fn nested(depth: u32, cancelling: bool) -> String {
    use std::fmt::Write as _;
    let mut d = String::new();
    for i in 0..depth {
        #[allow(clippy::cast_precision_loss)] // a few dozen
        let (lo, hi) = (10.3 + 1.7 * i as f32, 150.2 - 1.7 * i as f32);
        if cancelling && i % 2 == 1 {
            write!(d, "M{lo} {lo}V{hi}H{hi}V{lo}Z").unwrap();
        } else {
            write!(d, "M{lo} {lo}H{hi}V{hi}H{lo}Z").unwrap();
        }
    }
    d
}

fn check(what: &str, renderer: &Renderer, source: &str, mean: f64, scales: &[f32]) {
    let tree = usvg::Tree::from_str(source, &usvg::Options::default()).unwrap();
    for &scale in scales {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 600 at most
        let size = (
            (tree.size().width() * scale) as u32,
            (tree.size().height() * scale) as u32,
        );
        let ts = usvg::Transform::from_scale(scale, scale);
        let mut pixmap = tiny_skia::Pixmap::new(size.0, size.1).unwrap();
        resvg::render(&tree, ts, &mut pixmap.as_mut());
        compare(
            &format!("{what} at {scale}"),
            &canvas(renderer, &tree, size, ts),
            pixmap.data(),
            mean,
        );
    }
}

#[test]
fn shapes_look_like_resvgs() {
    check(
        "shapes",
        &Renderer::system().unwrap(),
        SHAPES,
        MEAN,
        &[1.0, 2.5],
    );
}

/// The sums are half floats: a path wound many times over must still
/// come out right under both rules, whatever the order of its contours.
#[test]
fn deep_windings_look_like_resvgs() {
    let renderer = Renderer::system().unwrap();
    for depth in [31, 32, 40] {
        for (rule, cancelling) in [
            ("nonzero", false),
            ("evenodd", false),
            ("nonzero", true),
            ("evenodd", true),
        ] {
            let source = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="160">
<g transform="rotate(7 80 80)"><path d="{}" fill="#2a62c4" fill-rule="{rule}"/></g></svg>"##,
                nested(depth, cancelling)
            );
            let what = format!("{depth} deep, {rule}, cancelling {cancelling}");
            // rings under two pixels wide: nearly every pixel is an edge
            check(&what, &renderer, &source, 4.0 * MEAN, &[1.0]);
        }
    }
}
