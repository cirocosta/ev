//! Experimental alternatives only; no production SVG loading policy.
//!
//! Intrinsic fixture dimensions are twice the logical viewBox dimensions.
//! Setup (fonts, reused trees, source pixmaps, image hashing, windows) is untimed.
//! GPUI's public wrapper includes `RenderImage` allocation; `SvgSize` is private,
//! so calling `render_pixmap` directly is not possible in GPUI 0.2.2.
//! GPUI uses warmed system fonts, whereas direct resvg uses bundled fonts only.
//! Frame cases measure CPU scene construction, not GPU upload or presentation.
use std::{hint::black_box, sync::Arc};

use gpui::{
    App, AppContext as _, Context, Image, ImageFormat, IntoElement, Render, RenderImage, Styled,
    Window, img, px,
};
use image::{Frame, RgbaImage};
use resvg::{tiny_skia, usvg};

use crate::bench::{self, Case, Sample, Timer};

struct Fixture {
    bytes: &'static [u8],
    width: u32,
    height: u32,
}

const FIXTURES: [Fixture; 3] = [
    Fixture {
        bytes: include_bytes!("../tests/svg/small-diagram.svg"),
        width: 640,
        height: 240,
    },
    Fixture {
        bytes: include_bytes!("../tests/svg/medium-chart.svg"),
        width: 960,
        height: 560,
    },
    Fixture {
        bytes: include_bytes!("../tests/svg/complex-illustration.svg"),
        width: 1120,
        height: 720,
    },
];

#[derive(Clone, Copy)]
enum Work {
    GpuiImage,
    FullParse,
    ReusedTree,
    DirectBgra,
    PngRoundtrip,
}

pub const CASES: &[Case] = &[
    Case::new("svg.small.gpui_image_parse_raster", 50_000, |cx| {
        run(cx, 0, Work::GpuiImage)
    }),
    Case::new("svg.small.resvg_full_parse_raster", 50_000, |cx| {
        run(cx, 0, Work::FullParse)
    }),
    Case::new("svg.small.resvg_reused_tree_raster", 50_000, |cx| {
        run(cx, 0, Work::ReusedTree)
    }),
    Case::new("svg.small.bgra_from_pixmap", 50_000, |cx| {
        run(cx, 0, Work::DirectBgra)
    }),
    Case::new("svg.small.png_encode_decode_from_pixmap", 50_000, |cx| {
        run(cx, 0, Work::PngRoundtrip)
    }),
    Case::new("svg.small.frame_cached_image", 8_333, |cx| {
        frames(cx, 0, false)
    }),
    Case::new("svg.small.frame_reused_tree_raster_bgra", 50_000, |cx| {
        frames(cx, 0, true)
    }),
    Case::new("svg.medium.gpui_image_parse_raster", 50_000, |cx| {
        run(cx, 1, Work::GpuiImage)
    }),
    Case::new("svg.medium.resvg_full_parse_raster", 50_000, |cx| {
        run(cx, 1, Work::FullParse)
    }),
    Case::new("svg.medium.resvg_reused_tree_raster", 50_000, |cx| {
        run(cx, 1, Work::ReusedTree)
    }),
    Case::new("svg.medium.bgra_from_pixmap", 50_000, |cx| {
        run(cx, 1, Work::DirectBgra)
    }),
    Case::new("svg.medium.png_encode_decode_from_pixmap", 50_000, |cx| {
        run(cx, 1, Work::PngRoundtrip)
    }),
    Case::new("svg.medium.frame_cached_image", 8_333, |cx| {
        frames(cx, 1, false)
    }),
    Case::new("svg.medium.frame_reused_tree_raster_bgra", 50_000, |cx| {
        frames(cx, 1, true)
    }),
    Case::new("svg.complex.gpui_image_parse_raster", 50_000, |cx| {
        run(cx, 2, Work::GpuiImage)
    }),
    Case::new("svg.complex.resvg_full_parse_raster", 50_000, |cx| {
        run(cx, 2, Work::FullParse)
    }),
    Case::new("svg.complex.resvg_reused_tree_raster", 50_000, |cx| {
        run(cx, 2, Work::ReusedTree)
    }),
    Case::new("svg.complex.bgra_from_pixmap", 50_000, |cx| {
        run(cx, 2, Work::DirectBgra)
    }),
    Case::new("svg.complex.png_encode_decode_from_pixmap", 50_000, |cx| {
        run(cx, 2, Work::PngRoundtrip)
    }),
    Case::new("svg.complex.frame_cached_image", 8_333, |cx| {
        frames(cx, 2, false)
    }),
    Case::new("svg.complex.frame_reused_tree_raster_bgra", 50_000, |cx| {
        frames(cx, 2, true)
    }),
];

fn options() -> usvg::Options<'static> {
    let mut options = usvg::Options {
        font_family: "IBM Plex Sans".into(),
        ..Default::default()
    };
    let db = options.fontdb_mut();
    for font in crate::theme::FONTS {
        db.load_font_data(font.to_vec());
    }
    db.set_sans_serif_family("IBM Plex Sans");
    db.set_monospace_family("IBM Plex Mono");
    options
}

fn raster(tree: &usvg::Tree, fixture: &Fixture) -> tiny_skia::Pixmap {
    let mut pixmap = tiny_skia::Pixmap::new(fixture.width, fixture.height).unwrap();
    resvg::render(tree, tiny_skia::Transform::identity(), &mut pixmap.as_mut());
    pixmap
}

fn check_pixels(bytes: &[u8], fixture: &Fixture) {
    assert_eq!(
        bytes.len(),
        fixture.width as usize * fixture.height as usize * 4
    );
    assert!(bytes.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
    black_box(bytes);
}

// tiny-skia stores premultiplied RGBA; image codecs and GPUI image frames
// expect straight channels. demultiply before either conversion alternative.
fn straight_rgba(pixmap: &tiny_skia::Pixmap) -> RgbaImage {
    let mut bytes = Vec::with_capacity(pixmap.data().len());
    for pixel in pixmap.pixels() {
        let color = pixel.demultiply();
        bytes.extend_from_slice(&[color.red(), color.green(), color.blue(), color.alpha()]);
    }
    RgbaImage::from_raw(pixmap.width(), pixmap.height(), bytes).unwrap()
}

fn bgra(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(rgba)]))
}

fn direct(pixmap: &tiny_skia::Pixmap) -> Arc<RenderImage> {
    bgra(straight_rgba(pixmap))
}

fn png_roundtrip(pixmap: &tiny_skia::Pixmap) -> Arc<RenderImage> {
    let rgba = straight_rgba(pixmap);
    let mut bytes = std::io::Cursor::new(Vec::new());
    rgba.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let decoded = image::load_from_memory_with_format(bytes.get_ref(), image::ImageFormat::Png)
        .unwrap()
        .into_rgba8();
    bgra(decoded)
}

fn run(cx: &mut App, index: usize, work: Work) -> Vec<Sample> {
    let fixture = &FIXTURES[index];
    let options = options();
    let tree = usvg::Tree::from_data(fixture.bytes, &options).unwrap();
    let pixmap = raster(&tree, fixture);
    check_pixels(pixmap.data(), fixture);
    // prove conversion alternatives produce the same output before timing.
    assert_eq!(
        direct(&pixmap).as_bytes(0),
        png_roundtrip(&pixmap).as_bytes(0)
    );
    let image = Image::from_bytes(ImageFormat::Svg, fixture.bytes.to_vec());
    let renderer = cx.svg_renderer();
    (0..100)
        .map(|_| {
            let start = Timer::start();
            match work {
                Work::GpuiImage => {
                    let output = image.to_image_data(renderer.clone()).unwrap();
                    let sample = start.stop();
                    check_pixels(output.as_bytes(0).unwrap(), fixture);
                    black_box(output);
                    sample
                }
                Work::FullParse | Work::ReusedTree => {
                    let output = if matches!(work, Work::FullParse) {
                        raster(
                            &usvg::Tree::from_data(fixture.bytes, &options).unwrap(),
                            fixture,
                        )
                    } else {
                        raster(&tree, fixture)
                    };
                    let sample = start.stop();
                    check_pixels(output.data(), fixture);
                    black_box(output);
                    sample
                }
                Work::DirectBgra | Work::PngRoundtrip => {
                    let output = if matches!(work, Work::DirectBgra) {
                        direct(&pixmap)
                    } else {
                        png_roundtrip(&pixmap)
                    };
                    let sample = start.stop();
                    check_pixels(output.as_bytes(0).unwrap(), fixture);
                    black_box(output);
                    sample
                }
            }
        })
        .collect()
}

struct Picture {
    fixture: &'static Fixture,
    tree: Option<usvg::Tree>,
    image: Arc<RenderImage>,
}

impl Render for Picture {
    #[allow(clippy::cast_precision_loss)] // fixture dimensions are below 2^24
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if let Some(tree) = &self.tree {
            self.image = direct(&raster(tree, self.fixture));
        }
        img(black_box(self.image.clone()))
            .w(px(self.fixture.width as f32 / 2.))
            .h(px(self.fixture.height as f32 / 2.))
    }
}

fn frames(cx: &mut App, index: usize, reraster: bool) -> Vec<Sample> {
    let fixture = &FIXTURES[index];
    let tree = usvg::Tree::from_data(fixture.bytes, &options()).unwrap();
    let pixmap = raster(&tree, fixture);
    check_pixels(pixmap.data(), fixture);
    let image = direct(&pixmap);
    let window = bench::window(cx, |_, cx| {
        cx.new(|_| Picture {
            fixture,
            tree: reraster.then_some(tree),
            image,
        })
    });
    bench::draw(cx, window);
    let samples = (0..100)
        .map(|_| {
            window.update(cx, |_, _, cx| cx.notify()).unwrap();
            bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}
