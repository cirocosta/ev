//! Native Home picker captures with the bundled shaper and Metal paint.

use super::offscreen::Window;
use crate::app::Setup;
use crate::mention::Mention;
use ev_ui::Role;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
#[ignore = "explicit Metal capture; EV_HOME_DIR_CAPTURE names the output directory"]
fn native_home_directory() {
    let output = std::env::var_os("EV_HOME_DIR_CAPTURE").expect("capture directory");
    let path = Path::new(&output);
    std::fs::create_dir_all(path).unwrap();
    for (width, dark) in [(1100, true), (680, false)] {
        let mut setup = Setup::new(Arc::new(crate::staged::home_folders(6)));
        setup.clock = crate::showcase::clock();
        let mut window = Window::new(setup, width, 750, dark);
        let project = [("ev", "ev")];
        let mentions = || {
            vec![Mention::Project {
                id: "ev".into(),
                name: "ev".into(),
            }]
        };
        window
            .desk()
            .stage_home(&project, mentions(), "fix the picker @dir:~/workspace/e");
        let field = |w: &Window| {
            w.script
                .handler()
                .geometry()
                .iter()
                .find(|n| n.role() == Role::TextField && n.label().starts_with("Send a message"))
                .expect("home field")
                .rect()
        };
        window.draw();
        let before = field(&window);
        let deadline = Instant::now() + Duration::from_secs(5);
        while window.desk().home_first_folder() != Some("ev") {
            assert!(Instant::now() < deadline, "folder reply");
            std::thread::sleep(Duration::from_millis(5));
            window.draw();
        }
        window.draw();
        assert_eq!(field(&window), before);
        window.save(path, &format!("home-directory-{width}"));

        let mut taken = mentions();
        taken.push(Mention::Directory("~/workspace/ev".into()));
        window.desk().stage_home(&project, taken, "fix the picker");
        window.draw();
        window.save(path, &format!("home-context-{width}"));
    }
}
