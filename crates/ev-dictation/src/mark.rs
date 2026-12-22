//! ev's mark for the menu bar: the waves of the app icon in one ink, which
//! the system tints. A gap keeps the bands apart, since the colors that do
//! it in the icon are not there, and the waves are taller to survive 18 points.
#![allow(unsafe_code)]

use block2::RcBlock;
use objc2::{rc::Retained, runtime::Bool};
use objc2_app_kit::{NSBezierPath, NSColor, NSGraphicsContext, NSImage};
use objc2_foundation::{NSPoint, NSRect, NSSize};

/// The side of the image, and of the icon's tile in it, in points.
const SIDE: f64 = 18.0;
const TILE: f64 = 16.0;
/// The tile's side and corner in `packaging/macos/ev-small.svg`, whose curve
/// the waves are.
const UNITS: f64 = 412.0;
const CORNER: f64 = 99.0;
/// Where the waves start, from the top.
const WAVES: [f64; 3] = [130.0, 240.0, 350.0];
const GAP: f64 = 44.0;
/// The part of the tile above the first wave is empty: the mark is centred
/// without it.
const EMPTY: f64 = 74.0;

pub(crate) fn image() -> Retained<NSImage> {
    sized(SIDE)
}

fn sized(side: f64) -> Retained<NSImage> {
    let draw = RcBlock::new(move |_: NSRect| {
        paint(side / SIDE);
        Bool::YES
    });
    let square = NSSize::new(side, side);
    let image = NSImage::imageWithSize_flipped_drawingHandler(square, true, &draw);
    image.setTemplate(true);
    image
}

/// How far a point of the curve lies from its start.
fn bend(y: f64) -> f64 {
    y * 1.3
}

fn paint(scale: f64) {
    let inset = (SIDE - TILE) / 2.0;
    let unit = TILE / UNITS;
    let at = |x: f64, y: f64| {
        let y = y - EMPTY / 2.0;
        NSPoint::new(scale * (inset + x * unit), scale * (inset + y * unit))
    };
    let (side, corner) = (scale * TILE, scale * CORNER * unit);
    NSGraphicsContext::saveGraphicsState_class();
    let tile = NSRect::new(at(0.0, 0.0), NSSize::new(side, side));
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(tile, corner, corner).addClip();
    NSColor::blackColor().setFill();
    for (i, &y) in WAVES.iter().enumerate() {
        let path = NSBezierPath::bezierPath();
        path.moveToPoint(at(0.0, y));
        path.curveToPoint_controlPoint1_controlPoint2(
            at(206.0, y + bend(-30.0)),
            at(80.0, y + bend(56.0)),
            at(140.0, y + bend(-76.0)),
        );
        path.curveToPoint_controlPoint1_controlPoint2(
            at(UNITS, y + bend(-52.0)),
            at(272.0, y + bend(16.0)),
            at(340.0, y + bend(16.0)),
        );
        if let Some(below) = WAVES.get(i + 1) {
            // back along the next wave, a gap above it
            let y = below - GAP;
            path.lineToPoint(at(UNITS, y + bend(-52.0)));
            path.curveToPoint_controlPoint1_controlPoint2(
                at(206.0, y + bend(-30.0)),
                at(340.0, y + bend(16.0)),
                at(272.0, y + bend(16.0)),
            );
            path.curveToPoint_controlPoint1_controlPoint2(
                at(0.0, y),
                at(140.0, y + bend(-76.0)),
                at(80.0, y + bend(56.0)),
            );
        } else {
            path.lineToPoint(at(UNITS, UNITS));
            path.lineToPoint(at(0.0, UNITS));
        }
        path.closePath();
        path.fill();
    }
    NSGraphicsContext::restoreGraphicsState_class();
}

#[cfg(test)]
mod tests {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    /// Draws it for a look: `EV_MARK_PNG=<file>`.
    #[test]
    fn the_mark_draws_three_bands() {
        let image = super::image();
        assert!(image.isTemplate());
        let tiff = image.TIFFRepresentation().expect("drawn");
        let bitmap = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff).unwrap();
        let (width, height) = (bitmap.pixelsWide(), bitmap.pixelsHigh());
        let ink = |y| {
            let color = bitmap.colorAtX_y(width / 2, y).expect("a pixel");
            color.alphaComponent() > 0.5
        };
        let column: Vec<bool> = (0..height).map(ink).collect();
        let bands = column.windows(2).filter(|p| !p[0] && p[1]).count();
        assert_eq!(bands, 3, "{column:?}");
        if let Some(path) = std::env::var_os("EV_MARK_PNG") {
            let large = super::sized(super::SIDE * 16.0);
            let tiff = large.TIFFRepresentation().expect("drawn");
            let bitmap = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &tiff).unwrap();
            // SAFETY: no properties are given.
            let png = unsafe {
                bitmap.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
            };
            std::fs::write(path, png.expect("png").to_vec()).unwrap();
        }
    }
}
