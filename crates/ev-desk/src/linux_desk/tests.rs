//! Runs the native window with an app that never changes. Start it with
//! `xvfb-run -a -s '-noreset -screen 0 1280x1024x24' cargo test -p ev-desk
//! --features linux-preview --lib linux_desk::tests -- --ignored`, with
//! `EV_TEST_XVFB=1 SDL_VIDEODRIVER=x11 LIBGL_ALWAYS_SOFTWARE=1`.

use std::time::{Duration, Instant};

use ev_draw::image::ImageStore;
use ev_draw::linux_egl::SdlEvent;
use ev_host::WindowId;
use ev_ui::{App, Id, Presenter as _, Style, Ui};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, ImageFormat, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::live::{PreviewScript, frame, request_frame, surface_event};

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

struct Preview {
    script: PreviewScript<Still>,
    window: WindowId,
    visible: bool,
    client: RustConnection,
    native: u32,
}

impl Preview {
    fn open() -> Self {
        // SAFETY: this test is the only user of SDL video in the process,
        // and its other X11 client does not use Xlib.
        #[allow(unsafe_code)]
        let (script, window) =
            unsafe { super::open(SIZE, ImageStore::new(), |cx| (Still, cx.system_theme())) }
                .unwrap();
        let (client, screen) = x11rb::connect(None).unwrap();
        let root = client.setup().roots[screen].root;
        let windows = client.query_tree(root).unwrap().reply().unwrap().children;
        let native = windows.into_iter().find(|&window| {
            let size = client.get_geometry(window).unwrap().reply().unwrap();
            (size.width, size.height) == SIZE
        });
        let native = native.expect("the preview's window");
        Self {
            script,
            window,
            visible: true,
            client,
            native,
        }
    }

    /// One pass of the loop, without input. Returns the native event.
    fn turn(&mut self) -> Option<SdlEvent> {
        let event = self.script.handler().presenter().window_event(10).unwrap();
        self.script.advance(Duration::from_millis(10));
        let event = event.map(|native| native.event);
        if let Some(event) = &event {
            surface_event(&mut self.script, self.window, event, &mut self.visible).unwrap();
        }
        self.script.wake_pending();
        frame(&mut self.script, self.window, self.visible, true).unwrap();
        event
    }

    /// Runs until `wanted` has come, if anything, and nothing is left to do.
    fn settle(&mut self, wanted: Option<fn(&SdlEvent) -> bool>) {
        let end = Instant::now() + Duration::from_secs(5);
        let (mut found, mut quiet) = (wanted.is_none(), 0);
        while !found || quiet < 20 {
            assert!(Instant::now() < end, "the window does not come to rest");
            let before = self.serial();
            let event = self.turn();
            found |= event
                .as_ref()
                .zip(wanted)
                .is_some_and(|(e, wanted)| wanted(e));
            let still = event.is_none() && self.serial() == before;
            quiet = if still { quiet + 1 } else { 0 };
        }
    }

    fn serial(&self) -> u64 {
        self.script.handler().presenter().serial()
    }

    /// Submits the unchanged scene, whether or not it is needed.
    fn submit(&mut self) {
        self.script.handler_mut().force_present();
        request_frame(&mut self.script, self.window);
        assert!(self.script.frame_now(self.window));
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

#[test]
#[ignore = "requires a private X11 display with SDL/OpenGL 4.3"]
fn an_unchanged_frame_is_drawn_only_if_the_window_lost_it() {
    assert_eq!(std::env::var("EV_TEST_XVFB").as_deref(), Ok("1"));
    let mut preview = Preview::open();
    preview.settle(None);
    let scene = preview.shown();
    assert!(scene.iter().any(|px| *px != scene[0]), "the text shows");

    // frames that change nothing are built, but not submitted. a finished
    // frame does not ask for another one either.
    let first = preview.serial();
    assert!(first > 0);
    for _ in 0..5 {
        request_frame(&mut preview.script, preview.window);
        preview.settle(None);
    }
    assert_eq!(preview.serial(), first);
    assert_eq!(preview.script.handler().last_presentation(), None);

    // an uncovered window is repaired by the same scene.
    preview.cover();
    assert_ne!(preview.shown(), scene, "the cover leaves a hole");
    preview.settle(Some(|event| matches!(event, SdlEvent::Expose)));
    let repaired = preview.serial();
    assert!(repaired > first);
    preview.assert_shows(&scene);
    request_frame(&mut preview.script, preview.window);
    preview.settle(None);
    assert_eq!(preview.serial(), repaired);

    // hide while both packets are in flight, so the newest is discarded.
    preview.submit();
    preview.submit();
    assert!(!preview.script.handler().presenter().can_build());
    let (script, window) = (&mut preview.script, preview.window);
    surface_event(script, window, &SdlEvent::Hide, &mut preview.visible).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !preview.script.handler().presenter().reap().unwrap() {
        assert!(Instant::now() < end, "the discarded frame asks for another");
        std::thread::sleep(Duration::from_millis(1));
    }
    preview.settle(None);
    let hidden = preview.serial();
    assert_eq!(hidden, repaired + 2, "nothing is drawn while hidden");
    let (script, window) = (&mut preview.script, preview.window);
    surface_event(script, window, &SdlEvent::Reveal, &mut preview.visible).unwrap();
    preview.settle(None);
    assert!(preview.serial() > hidden);
    preview.assert_shows(&scene);

    // a new width draws, and the old one brings the old pixels back.
    let before = preview.serial();
    preview.resize(720);
    let wide = preview.serial();
    assert!(wide > before);
    assert_eq!(preview.shown().len(), 720 * usize::from(SIZE.1));
    preview.resize(SIZE.0.into());
    assert!(preview.serial() > wide);
    preview.assert_shows(&scene);
}
