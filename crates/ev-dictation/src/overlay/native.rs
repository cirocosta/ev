//! The click-through `AppKit` panel; Core Animation interpolates the contours.
#![allow(unsafe_code)]

use super::{
    ANIMATION, ERROR_NOTICE, GAP, HEIGHT, Pending, Snapshot, State, WIDTH, centerline, publish,
    trace, x_of,
};
use crate::status::Status;
use ev_voice::dictate::Waveform;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityGroupRole, NSApplication, NSBackingStoreType,
    NSBitmapImageFileType, NSColor, NSEvent, NSGraphicsContext, NSPanel, NSScreen,
    NSStatusWindowLevel, NSView, NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{
    NSArray, NSDictionary, NSNumber, NSObjectNSKeyValueCoding, NSObjectProtocol, NSString,
    ns_string,
};
use objc2_quartz_core::{
    CABasicAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction,
    CAShapeLayer, CATransaction, kCALineCapRound,
};
use std::{cell::RefCell, time::Duration};

// SAFETY: NSPanel has no subclassing requirements. The two overrides use their
// AppKit signatures and guarantee that showing the panel cannot take focus.
define_class!(
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    struct VoicePanel;

    impl VoicePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { false }
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool { false }
    }
);

thread_local! { static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) }; }

pub fn install(mtm: MainThreadMarker) {
    OVERLAY.with(|slot| *slot.borrow_mut() = Some(Overlay::new(mtm)));
}

/// Draws one queued snapshot; called on the main thread only.
pub(super) fn render(snapshot: Snapshot) {
    let mtm = MainThreadMarker::new().expect("overlay on main queue");
    OVERLAY.with(|slot| {
        if let Some(overlay) = slot.borrow_mut().as_mut() {
            overlay.render(mtm, snapshot);
        }
    });
}

struct Overlay {
    panel: Retained<VoicePanel>,
    view: Retained<NSView>,
    root: Retained<CALayer>,
    wave: Retained<CAShapeLayer>,
    revision: u64,
    _accessibility_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

impl Overlay {
    fn new(mtm: MainThreadMarker) -> Self {
        // SAFETY: initialized with a nonactivating style, retained for the app's
        // lifetime; releasedWhenClosed is disabled because no controller owns it.
        let panel = unsafe {
            let panel: Retained<VoicePanel> = msg_send![VoicePanel::alloc(mtm),
                initWithContentRect: rect(0.0, 0.0, WIDTH, HEIGHT),
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ];
            panel.setReleasedWhenClosed(false);
            panel
        };
        panel.setTitle(ns_string!("ev dictation"));
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        panel.setIgnoresMouseEvents(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let view = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, WIDTH, HEIGHT));
        view.setAccessibilityElement(true);
        // SAFETY: immutable framework-provided role constant.
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityGroupRole }));
        panel.setContentView(Some(&view));
        let root = CALayer::layer();
        root.setFrame(rect(0.0, 0.0, WIDTH, HEIGHT));
        root.setCornerRadius(HEIGHT / 2.0);
        root.setBackgroundColor(Some(&color(0x00f7_f6f2)));
        root.setBorderColor(Some(&color(0x00c7_c3b8)));
        root.setBorderWidth(0.5);
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        let wave = CAShapeLayer::layer();
        wave.setFrame(rect(0.0, 0.0, WIDTH, HEIGHT));
        wave.setFillColor(None);
        wave.setStrokeColor(Some(&color(0x00b4_7b29)));
        wave.setLineWidth(1.85);
        // SAFETY: framework-provided immutable line cap constant.
        wave.setLineCap(unsafe { kCALineCapRound });
        wave.setPath(Some(&contour(&[0.0; super::BINS])));
        root.addSublayer(&wave);
        // Re-render even while finishing without audio updates, so enabling
        // Reduced Motion stops existing compositor animations immediately.
        let changed = block2::RcBlock::new(|_| {
            publish(Pending::refresh);
        });
        // SAFETY: no object filter or queue; this sendable block only touches
        // the mutex mailbox and schedules AppKit work on the main thread.
        let accessibility_observer = unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                    None,
                    None,
                    &changed,
                )
        };
        Self {
            panel,
            view,
            root,
            wave,
            revision: 0,
            _accessibility_observer: accessibility_observer,
        }
    }

    fn render(&mut self, mtm: MainThreadMarker, snapshot: Snapshot) {
        let Snapshot {
            state,
            revision,
            waveform,
        } = snapshot;
        let reduced = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if revision != self.revision {
            let was_hidden = !self.panel.isVisible();
            self.revision = revision;
            self.root.removeAllAnimations();
            self.wave.removeAllAnimations();
            self.wave.setPath(Some(&contour(&[0.0; super::BINS])));
            self.wave
                .setOpacity(if state == State::Starting { 0.45 } else { 1.0 });
            let rgb = match state {
                State::Starting | State::Finishing => 0x0092_9087,
                State::Error => 0x00ad_7525,
                _ => 0x00b4_7b29,
            };
            self.wave.setStrokeColor(Some(&color(rgb)));
            let description = match state {
                State::Idle | State::Completed => "ev dictation idle",
                State::Starting => "ev dictation starting microphone",
                State::Listening => "ev dictation listening; Esc cancels",
                State::Finishing => "ev dictation finishing transcript; microphone stopped",
                State::Error => "ev dictation error; see the menu bar for details",
            };
            self.view
                .setAccessibilityLabel(Some(&NSString::from_str(description)));
            if matches!(state, State::Idle | State::Completed) {
                self.panel.orderOut(None);
            } else {
                if was_hidden {
                    self.position(mtm);
                }
                self.panel.orderFrontRegardless();
                if was_hidden && !reduced {
                    fade_in(&self.root);
                }
            }
            if state == State::Finishing && !reduced {
                breathe(&self.wave);
            }
            if state == State::Error {
                dispatch2::DispatchQueue::main()
                    .after(
                        ERROR_NOTICE.try_into().expect("short overlay timeout"),
                        move || publish(|pending| pending.expire(revision)),
                    )
                    .expect("schedule overlay timeout");
            }
        }
        if reduced {
            self.root.removeAllAnimations();
            self.wave.removeAllAnimations();
            self.wave.setPath(Some(&contour(&[0.0; super::BINS])));
        } else if state == State::Listening
            && let Some(waveform) = waveform
        {
            animate_contour(&self.wave, &waveform);
        }
        CATransaction::commit();
    }

    fn position(&self, mtm: MainThreadMarker) {
        let screens = NSScreen::screens(mtm);
        let pointer = NSEvent::mouseLocation();
        let screen = screens
            .iter()
            .find(|screen| contains(screen.frame(), pointer))
            .or_else(|| screens.firstObject());
        if let Some(screen) = screen {
            self.panel.setFrameOrigin(origin(screen.visibleFrame()));
            let scale = screen.backingScaleFactor();
            self.root.setContentsScale(scale);
            self.wave.setContentsScale(scale);
        }
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn color(rgb: u32) -> CFRetained<CGColor> {
    CGColor::new_srgb(
        f64::from((rgb >> 16) & 255) / 255.0,
        f64::from((rgb >> 8) & 255) / 255.0,
        f64::from(rgb & 255) / 255.0,
        1.0,
    )
}

fn contains(frame: CGRect, point: CGPoint) -> bool {
    point.x >= frame.origin.x
        && point.x < frame.origin.x + frame.size.width
        && point.y >= frame.origin.y
        && point.y < frame.origin.y + frame.size.height
}

fn origin(visible: CGRect) -> CGPoint {
    CGPoint::new(
        visible.origin.x + (visible.size.width - WIDTH) / 2.0,
        visible.origin.y + GAP,
    )
}

fn contour(peaks: &Waveform) -> CFRetained<CGMutablePath> {
    let path = CGMutablePath::new();
    let points = trace(peaks);
    let y = |height| centerline() + height;
    let mut previous = CGPoint::new(x_of(0), y(points[0]));
    // Monotone cubic segments do not invent overshooting peaks. Every path has
    // identical topology, so Core Animation can interpolate without shape jumps.
    // SAFETY: the live path is private; the null transform means identity.
    unsafe { CGMutablePath::move_to_point(Some(&path), std::ptr::null(), previous.x, previous.y) };
    for (bin, height) in (1_u32..).zip(&points[1..]) {
        let next = CGPoint::new(x_of(bin), y(*height));
        let midpoint = f64::midpoint(previous.x, next.x);
        // SAFETY: live path and identity transform, as above.
        unsafe {
            CGMutablePath::add_curve_to_point(
                Some(&path),
                std::ptr::null(),
                midpoint,
                previous.y,
                midpoint,
                next.y,
                next.x,
                next.y,
            );
        }
        previous = next;
    }
    path
}

fn animate_contour(wave: &CAShapeLayer, peaks: &Waveform) {
    // KVC returns CA's Objective-C representation of CGPath, avoiding a raw
    // CF-to-Objective-C cast. Presentation may be absent before the first commit.
    // SAFETY: presentationLayer is only read on the main thread; inherited KVC
    // asks for the public, animatable CAShapeLayer.path property.
    let from = unsafe { wave.presentationLayer() }
        .and_then(|layer| layer.valueForKey(ns_string!("path")))
        .or_else(|| wave.valueForKey(ns_string!("path")))
        .expect("wave has a path");
    wave.setPath(Some(&contour(peaks)));
    let target = wave.valueForKey(ns_string!("path")).expect("target path");
    wave.setPath(Some(&contour(&[0.0; super::BINS])));
    let rest = wave.valueForKey(ns_string!("path")).expect("rest path");
    let animation = CAKeyframeAnimation::animationWithKeyPath(Some(ns_string!("path")));
    // SAFETY: all three values are CGPaths returned by the same path property.
    unsafe { animation.setValues(Some(&NSArray::from_slice(&[&*from, &*target, &*rest]))) };
    animation.setKeyTimes(Some(&NSArray::from_retained_slice(&[
        NSNumber::new_f64(0.0),
        NSNumber::new_f64(1.0 / 9.0),
        NSNumber::new_f64(1.0),
    ])));
    animation.setDuration(ANIMATION.as_secs_f64());
    wave.addAnimation_forKey(&animation, Some(ns_string!("voice")));
}

fn fade_in(layer: &CALayer) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(ns_string!("opacity")));
    // SAFETY: opacity animations take numeric values.
    unsafe {
        animation.setFromValue(Some(&NSNumber::new_f32(0.0)));
        animation.setToValue(Some(&NSNumber::new_f32(1.0)));
    }
    animation.setDuration(0.14);
    layer.addAnimation_forKey(&animation, Some(ns_string!("appear")));
}

fn breathe(layer: &CALayer) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(ns_string!("opacity")));
    // SAFETY: opacity animations take numeric values.
    unsafe {
        animation.setFromValue(Some(&NSNumber::new_f32(0.35)));
        animation.setToValue(Some(&NSNumber::new_f32(0.8)));
    }
    animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(
        0.42, 0.0, 0.58, 1.0,
    )));
    animation.setDuration(0.8);
    animation.setAutoreverses(true);
    animation.setRepeatCount(f32::INFINITY);
    layer.addAnimation_forKey(&animation, Some(ns_string!("finishing")));
}

/// Bounded visual fixture: no microphone, credentials, hotkeys or keystrokes.
pub fn preview() {
    let steady = std::env::var_os("EV_DICTATION_PREVIEW_STEADY").is_some();
    std::thread::spawn(move || {
        let captures =
            std::env::var_os("EV_DICTATION_PREVIEW_CAPTURE").map(std::path::PathBuf::from);
        if let Some(dir) = &captures {
            std::fs::create_dir_all(dir).expect("preview capture directory");
        }
        preview_state(Status::Starting);
        std::thread::sleep(Duration::from_secs(1));
        preview_capture(captures.as_deref(), "01-starting");
        preview_state(Status::Listening);
        preview_capture(captures.as_deref(), "02-listening");
        let began = std::time::Instant::now();
        let mut onset_logged = false;
        for sample in 0..1500 {
            let time = began.elapsed().as_secs_f64();
            if steady && time >= 1.0 && !onset_logged {
                let unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("wall clock")
                    .as_secs_f64();
                println!("preview stimulus_onset_unix={unix:.9}");
                onset_logged = true;
            }
            let mut peaks = [0.0; super::BINS];
            for (bin, peak) in (0_u32..).zip(&mut peaks) {
                let t = time - f64::from(31 - bin) * 0.005;
                #[allow(clippy::cast_possible_truncation)]
                {
                    *peak = if steady {
                        if time < 1.0 {
                            0.0
                        } else {
                            ((time * 17.0 - f64::from(bin) * 0.4).sin() * 0.12 + 0.18) as f32
                        }
                    } else {
                        ((t * 12.0).sin().abs() * (t * 2.3).sin().abs().powi(3) * 0.32) as f32
                    };
                }
            }
            super::waveform(1, peaks);
            if sample == 75 {
                preview_capture(captures.as_deref(), "03-waveform");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(2));
        preview_state(Status::Transcribing);
        preview_capture(captures.as_deref(), "04-transcribing");
        std::thread::sleep(Duration::from_secs(3));
        preview_state(Status::Error("preview".into()));
        preview_capture(captures.as_deref(), "05-error");
        std::thread::sleep(Duration::from_secs(4));
        preview_state(Status::Idle);
        dispatch2::DispatchQueue::main().exec_async(|| {
            let mtm = MainThreadMarker::new().expect("preview on main queue");
            NSApplication::sharedApplication(mtm).terminate(None);
        });
    });
}

/// read back only our own view; this never captures the screen or another app.
fn preview_capture(dir: Option<&std::path::Path>, name: &str) {
    let Some(path) = dir.map(|dir| dir.join(format!("{name}.png"))) else {
        return;
    };
    let (sent, received) = std::sync::mpsc::sync_channel(1);
    dispatch2::DispatchQueue::main().exec_async(move || {
        OVERLAY.with(|slot| {
            let overlay = slot.borrow();
            let overlay = overlay.as_ref().expect("installed overlay");
            let rect = overlay.view.bounds();
            let image = overlay
                .view
                .bitmapImageRepForCachingDisplayInRect(rect)
                .expect("preview bitmap");
            let graphics = NSGraphicsContext::graphicsContextWithBitmapImageRep(&image)
                .expect("preview graphics context");
            let context = graphics.CGContext();
            // the bitmap context already maps the view's points to backing pixels.
            // SAFETY: presentation layers are read only on the main thread.
            let layer =
                unsafe { overlay.root.presentationLayer() }.unwrap_or_else(|| overlay.root.clone());
            layer.renderInContext(&context);
            println!(
                "preview readback {}: reduced_motion={}",
                path.display(),
                NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion(),
            );
            // SAFETY: an empty properties dictionary supplies no invalid values.
            let png = unsafe {
                image.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &NSDictionary::new(),
                )
            }
            .expect("preview PNG");
            assert!(png.writeToFile_atomically(
                &NSString::from_str(path.to_str().expect("preview path is UTF-8")),
                true,
            ));
            println!("preview capture {}", path.display());
        });
        sent.send(()).expect("preview alive");
    });
    received
        .recv_timeout(Duration::from_secs(3))
        .expect("native preview readback");
}

// Keep fixture assertions on the main thread and compare focus around the
// actual queued delivery, not across seconds in which the user could switch apps.
fn preview_state(status: Status) {
    let (sent, received) = std::sync::mpsc::sync_channel(1);
    dispatch2::DispatchQueue::main().exec_async(move || {
        let before =
            NSWorkspace::sharedWorkspace().frontmostApplication().map(|app| app.processIdentifier());
        super::show(1, &status);
        dispatch2::DispatchQueue::main().exec_async(move || {
            let after = NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .map(|app| app.processIdentifier());
            OVERLAY.with(|slot| {
                let overlay = slot.borrow();
                let overlay = overlay.as_ref().expect("installed overlay");
                assert!(!overlay.panel.canBecomeKeyWindow());
                assert!(!overlay.panel.canBecomeMainWindow());
                assert!(!overlay.panel.isKeyWindow());
                assert!(!overlay.panel.isMainWindow());
                assert!(overlay.panel.ignoresMouseEvents());
                // SAFETY: this private root contains only our CAShapeLayer.
                assert_eq!(unsafe { overlay.root.sublayers() }.expect("waveform layer").len(), 1);
                assert_eq!(overlay.panel.isVisible(), status != Status::Idle);
                if status == Status::Idle {
                    assert!(overlay.wave.animationKeys().is_none_or(|keys| keys.is_empty()));
                }
            });
            assert_eq!(before, after, "overlay must preserve foreground application");
            println!(
                "preview {status:?}: visibility, nonactivation, click-through and foreground checks passed"
            );
            sent.send(()).expect("preview alive");
        });
    });
    received
        .recv_timeout(Duration::from_secs(3))
        .expect("native preview check");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_uses_global_visible_frame_including_negative_origins() {
        assert_eq!(
            origin(rect(-1920.0, -200.0, 1920.0, 1000.0)),
            CGPoint::new(-1002.0, -184.0)
        );
        assert!(contains(
            rect(-1920.0, 0.0, 1920.0, 1080.0),
            CGPoint::new(-1.0, 12.0)
        ));
        assert!(!contains(
            rect(-1920.0, 0.0, 1920.0, 1080.0),
            CGPoint::new(0.0, 12.0)
        ));
    }

    #[test]
    fn single_contour_rests_on_the_capsule_centerline() {
        let path = contour(&[0.0; super::super::BINS]);
        let bounds = objc2_core_graphics::CGPath::bounding_box(Some(&path));
        assert_eq!(bounds.origin.y, HEIGHT / 2.0);
        assert_eq!(bounds.size.height, 0.0);
        assert_eq!(bounds.origin.x, 18.0);
        assert_eq!(bounds.size.width, 48.0);
    }

    #[test]
    fn contours_are_finite_and_stay_inside_capsule() {
        for input in [0.0, 0.02, 0.15, 1.0, f32::NAN] {
            let peaks = std::array::from_fn(|i| if i % 2 == 0 { input } else { 0.0 });
            let path = contour(&peaks);
            let bounds = objc2_core_graphics::CGPath::bounding_box(Some(&path));
            assert!(bounds.origin.x >= 0.0 && bounds.origin.y >= 0.0);
            assert!(bounds.origin.x + bounds.size.width <= WIDTH);
            assert!(bounds.origin.y + bounds.size.height <= HEIGHT);
        }
    }

    #[test]
    fn equal_loudness_with_different_timing_draws_different_waveforms() {
        let mut early = [0.0; super::super::BINS];
        let mut late = [0.0; super::super::BINS];
        early[4] = 0.3;
        late[28] = 0.3;
        assert!(!objc2_core_graphics::CGPath::equal_to_path(
            Some(&contour(&early)),
            Some(&contour(&late))
        ));
    }
}
