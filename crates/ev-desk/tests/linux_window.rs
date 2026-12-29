//! Runs the native Linux window with an app that never changes, and reads
//! what it shows with a second X11 client. SDL needs the first thread of the
//! process, so this has its own `main`. It does nothing without a private
//! display:
//!
//! ```sh
//! EV_TEST_XVFB=1 SDL_VIDEODRIVER=x11 LIBGL_ALWAYS_SOFTWARE=1 \
//!   xvfb-run -a -s '-noreset -screen 0 1280x1024x24' \
//!   cargo test -p ev-desk --features linux-preview --test linux_window
//! ```

#[cfg(target_os = "linux")]
fn main() {
    if std::env::var("EV_TEST_XVFB").as_deref() == Ok("1") {
        linux::an_unchanged_frame_is_drawn_only_if_the_window_lost_it();
        println!("ok");
    } else {
        println!("skipped: set EV_TEST_XVFB=1 on a private X11 display");
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
mod linux {
    use std::time::{Duration, Instant};

    use ev_desk::linux_desk::NativeWindow;
    use ev_draw::linux_egl::SdlEvent;
    use ev_ui::{App, Id, Style, Ui};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, ImageFormat, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    const SIZE: (u16, u16) = (640, 480);

    struct Still;

    impl App for Still {
        fn build(&mut self, ui: &mut Ui) {
            let (body, fill) = (ui.theme().body, ui.theme().background);
            let page = Style::column().grow().pad(24.0).gap(8.0).fill(fill);
            ui.container(Id::new("page"), &page, |ui| {
                for row in 0..16 {
                    let id = Id::new("row").with(row);
                    ui.label(id, "A line that stays the same", &body, false);
                }
            });
        }
    }

    struct Rig {
        preview: NativeWindow<Still>,
        client: RustConnection,
        native: u32,
    }

    impl Rig {
        fn open() -> Self {
            // SAFETY: `main` calls this first. The other X11 client is not Xlib.
            #[allow(unsafe_code)]
            let preview = unsafe { NativeWindow::open(SIZE, |cx| (Still, cx.system_theme())) };
            let preview = preview.unwrap();
            let (client, screen) = x11rb::connect(None).unwrap();
            let root = client.setup().roots[screen].root;
            let windows = client.query_tree(root).unwrap().reply().unwrap().children;
            let native = windows.into_iter().find(|&window| {
                let size = client.get_geometry(window).unwrap().reply().unwrap();
                (size.width, size.height) == SIZE
            });
            let native = native.expect("the preview's window");
            Self {
                preview,
                client,
                native,
            }
        }

        /// Runs until `wanted` has come, if anything, and nothing is left to do.
        fn settle(&mut self, wanted: Option<fn(&SdlEvent) -> bool>) {
            let end = Instant::now() + Duration::from_secs(5);
            let (mut found, mut quiet) = (wanted.is_none(), 0);
            while !found || quiet < 20 {
                assert!(Instant::now() < end, "the window does not come to rest");
                let before = self.preview.serial();
                let event = self.preview.turn().unwrap();
                found |= event
                    .as_ref()
                    .zip(wanted)
                    .is_some_and(|(e, wanted)| wanted(e));
                let still = event.is_none() && self.preview.serial() == before;
                quiet = if still { quiet + 1 } else { 0 };
            }
        }

        /// Collects every frame. True if the newest has to be drawn again.
        fn collect(&self) -> bool {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                let again = self.preview.reap().unwrap();
                if self.preview.uncollected() == 0 {
                    return again;
                }
                assert!(Instant::now() < end, "a frame is not finished");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// The pixels in the window, without the padding byte.
        fn shown(&self) -> Vec<[u8; 3]> {
            let size = self.client.get_geometry(self.native).unwrap();
            let size = size.reply().unwrap();
            let (width, height) = (size.width, size.height);
            let format = ImageFormat::Z_PIXMAP;
            let image = self
                .client
                .get_image(format, self.native, 0, 0, width, height, u32::MAX);
            let data = image.unwrap().reply().unwrap().data;
            let (pixels, _) = data.as_chunks::<4>();
            pixels.iter().map(|px| [px[0], px[1], px[2]]).collect()
        }

        /// The last copy to the window may still be on its way.
        #[track_caller]
        fn assert_shows(&self, want: &[[u8; 3]]) {
            let end = Instant::now() + Duration::from_secs(2);
            while self.shown() != want {
                assert!(Instant::now() < end, "the window shows something else");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Puts a window over a part of this one and takes it away again.
        fn cover(&self) {
            let cover = self.client.generate_id().unwrap();
            let at = self.client.get_geometry(self.native).unwrap();
            let at = at.reply().unwrap();
            let (x, y) = (at.x + 20, at.y + 20);
            let look = CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(0x00ff_0000);
            let class = WindowClass::INPUT_OUTPUT;
            self.client
                .create_window(0, cover, at.root, x, y, 200, 120, 0, class, 0, &look)
                .unwrap();
            self.client.map_window(cover).unwrap();
            self.client.sync().unwrap();
            self.client.destroy_window(cover).unwrap();
            self.client.sync().unwrap();
        }

        fn resize(&mut self, width: u32) {
            let size = ConfigureWindowAux::new().width(width);
            self.client.configure_window(self.native, &size).unwrap();
            self.client.sync().unwrap();
            self.settle(Some(|event| matches!(event, SdlEvent::Resize(_))));
        }
    }

    pub fn an_unchanged_frame_is_drawn_only_if_the_window_lost_it() {
        let mut rig = Rig::open();
        rig.settle(None);
        let scene = rig.shown();
        assert!(scene.iter().any(|px| *px != scene[0]), "the text shows");

        // frames that change nothing are built, but not submitted. a finished
        // frame does not ask for another one either.
        let first = rig.preview.serial();
        assert!(first > 0);
        for _ in 0..5 {
            rig.preview.request_frame();
            rig.settle(None);
        }
        assert_eq!(rig.preview.serial(), first);
        assert_eq!(rig.preview.last_presentation(), None);

        // an uncovered window is repaired by the same scene.
        rig.cover();
        assert_ne!(rig.shown(), scene, "the cover leaves a hole");
        rig.settle(Some(|event| matches!(event, SdlEvent::Expose)));
        let repaired = rig.preview.serial();
        assert!(repaired > first);
        rig.assert_shows(&scene);
        rig.preview.request_frame();
        rig.settle(None);
        assert_eq!(rig.preview.serial(), repaired);

        // hide with two frames in the queue. the worker may draw them before
        // the window hides or discard them, and both are fine.
        assert!(rig.preview.submit());
        assert!(rig.preview.submit());
        assert_eq!(rig.preview.uncollected(), 2);
        rig.preview.handle(&SdlEvent::Hide).unwrap();
        rig.collect();
        // a hidden window takes no frame. the refused one is still wanted, but
        // it waits until the window shows again.
        let hidden = rig.preview.serial();
        assert!(rig.preview.submit());
        assert_eq!(
            (rig.preview.serial(), rig.preview.uncollected()),
            (hidden, 0)
        );
        assert!(rig.collect(), "the refused frame is still wanted");
        rig.settle(None);
        assert_eq!(
            rig.preview.serial(),
            hidden,
            "nothing is drawn while hidden"
        );
        rig.preview.handle(&SdlEvent::Reveal).unwrap();
        rig.settle(None);
        assert!(rig.preview.serial() > hidden);
        rig.assert_shows(&scene);

        // a new width draws, and the old one brings the old pixels back.
        let before = rig.preview.serial();
        rig.resize(720);
        let wide = rig.preview.serial();
        assert!(wide > before);
        assert_eq!(rig.shown().len(), 720 * usize::from(SIZE.1));
        rig.resize(SIZE.0.into());
        assert!(rig.preview.serial() > wide);
        rig.assert_shows(&scene);
    }
}
