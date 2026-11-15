//! Perf cases for `ev-gauge`: `make canvas-perf`, or `cargo run --release
//! -p ev-canvas --example perf -- [args]`.
//!
//! The load is what ev draws: every 512 px tile of `ev-mermaid`'s
//! fixtures at 2 px per unit (a retina window). A sample is one tile on
//! the calling thread:
//!
//! - `tile.resvg`: what ev does today, the tile rasterized on the CPU.
//! - `tile.scene`: the CPU half of the canvas, the tree walked and its
//!   paths stroked and cut into lines.
//! - `tile.render`: the other CPU half, the scene encoded and committed.
//!   The GPU is awaited outside the sample; `gpu_us` is its time for a
//!   tile and `wall_us` the time from the commit to the finished texture.
//!
//! `comb.*` is a path made to be slow here: 250 teeth as one contour, so
//! each of its 500 tall lines adds to every pixel up to the far side.

#[cfg(target_os = "macos")]
mod cases {
    use std::cell::RefCell;
    use std::fmt::Write as _;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ev_canvas::{Color, Renderer, Scene, svg};
    use ev_gauge::{Case, Run};
    use ev_raster::diagram::{self, Colors, Themed};
    use resvg::{tiny_skia, usvg};

    pub const CASES: &[Case] = &[
        Case::new("tile.resvg", 5_000, tile_resvg),
        Case::new("tile.scene", 200, tile_scene),
        Case::new("tile.render", 200, tile_render),
        Case::new("comb.resvg", 60_000, comb_resvg),
        Case::new("comb.scene", 1_000, comb_scene),
        Case::new("comb.render", 200, comb_render),
    ];

    const PER_UNIT: f32 = 2.0;
    const COMB: u32 = 512;

    struct Tile {
        themed: Arc<Themed>,
        col: u32,
        row: u32,
        size: (u32, u32),
        ts: usvg::Transform,
    }

    struct World {
        renderer: Renderer,
        tiles: Vec<Tile>,
        comb: usvg::Tree,
    }

    thread_local! {
        static WORLD: RefCell<Option<World>> = RefCell::new(World::new());
    }

    fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "mmd") {
                out.push(path);
            }
        }
    }

    impl World {
        fn new() -> Option<Self> {
            let renderer = Renderer::system().ok()?;
            let mut files = Vec::new();
            sources(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../ev-mermaid/tests"),
                &mut files,
            );
            files.sort();
            let mut tiles = Vec::new();
            for file in files {
                let Ok(diagram) = diagram::layout(&std::fs::read_to_string(file).ok()?) else {
                    continue;
                };
                let diagram = Arc::new(diagram);
                let themed = diagram.themed(Colors::dark());
                themed.tree().ok()?;
                let grid = diagram.grid(PER_UNIT);
                for (col, row) in (0..grid.rows).flat_map(|r| (0..grid.cols).map(move |c| (c, r))) {
                    let (x, y, w, h) = grid.tile(col, row)?;
                    #[allow(clippy::cast_precision_loss)] // tile origins
                    let ts = usvg::Transform::from_row(
                        PER_UNIT,
                        0.0,
                        0.0,
                        PER_UNIT,
                        -(x as f32),
                        -(y as f32),
                    );
                    tiles.push(Tile {
                        themed: Arc::clone(&themed),
                        col,
                        row,
                        size: (w, h),
                        ts,
                    });
                }
            }
            let mut d = String::from("M0 500H500V490");
            for tooth in (0..250).rev() {
                let x = tooth * 2;
                write!(d, "H{}V6H{x}V490", x + 1).ok()?;
            }
            let comb = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="{COMB}" height="{COMB}">
<path d="{d}Z" fill="#8ab4f8" transform="translate(6.3 3.7)"/></svg>"##
            );
            let comb = usvg::Tree::from_str(&comb, &usvg::Options::default()).ok()?;
            Some(Self {
                renderer,
                tiles,
                comb,
            })
        }

        fn scene(tile: &Tile) -> Scene {
            let mut scene = Scene::new(tile.size.0, tile.size.1, Color::TRANSPARENT);
            if let Ok(tree) = tile.themed.tree() {
                let _ = svg::draw(&mut scene, tree, tile.ts);
            }
            scene
        }

        fn comb_scene(&self) -> Scene {
            let mut scene = Scene::new(COMB, COMB, Color::TRANSPARENT);
            let _ = svg::draw(&mut scene, &self.comb, usvg::Transform::identity());
            scene
        }

        /// Renders each scene as one sample, and notes what the GPU took.
        fn render(&self, run: &mut Run, scenes: &[Scene]) {
            let (mut gpu, mut wall) = (Duration::ZERO, Duration::ZERO);
            for scene in scenes {
                let started = Instant::now();
                let Ok(frame) = run.sample(|| self.renderer.render(scene)) else {
                    continue;
                };
                if let Ok((_, time)) = frame.finish() {
                    gpu += time;
                    wall += started.elapsed();
                }
            }
            #[allow(clippy::cast_precision_loss)] // a few hundred scenes
            let per = |d: Duration| d.as_secs_f64() * 1e6 / scenes.len() as f64;
            run.note("gpu_us", per(gpu));
            run.note("wall_us", per(wall));
        }
    }

    fn with_world(work: impl FnOnce(&World)) {
        WORLD.with_borrow(|world| world.as_ref().map(work));
    }

    fn tile_resvg(run: &mut Run) {
        with_world(|world| {
            for tile in &world.tiles {
                let _ = run.sample(|| tile.themed.tile(PER_UNIT, tile.col, tile.row));
            }
        });
    }

    fn tile_scene(run: &mut Run) {
        with_world(|world| {
            for tile in &world.tiles {
                run.sample(|| World::scene(tile));
            }
        });
    }

    fn tile_render(run: &mut Run) {
        with_world(|world| {
            let scenes: Vec<Scene> = world.tiles.iter().map(World::scene).collect();
            world.render(run, &scenes);
        });
    }

    fn comb_resvg(run: &mut Run) {
        with_world(|world| {
            for _ in 0..16 {
                run.sample(|| {
                    let mut pixmap = tiny_skia::Pixmap::new(COMB, COMB)?;
                    resvg::render(
                        &world.comb,
                        usvg::Transform::identity(),
                        &mut pixmap.as_mut(),
                    );
                    Some(pixmap)
                });
            }
        });
    }

    fn comb_scene(run: &mut Run) {
        with_world(|world| {
            for _ in 0..16 {
                run.sample(|| world.comb_scene());
            }
        });
    }

    fn comb_render(run: &mut Run) {
        with_world(|world| {
            let scenes: Vec<Scene> = (0..16).map(|_| world.comb_scene()).collect();
            world.render(run, &scenes);
        });
    }
}

#[cfg(target_os = "macos")]
fn main() {
    let baseline = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../perf/canvas-baseline.json"
    );
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(i32::from(ev_gauge::main(
        cases::CASES,
        std::path::Path::new(baseline),
        &args,
    )));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
