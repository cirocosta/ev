use ev_desk::{settings::Files, showcase};

use super::{Rig, calm};

pub fn settings_rig() -> (tempfile::TempDir, Rig) {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    (dir, rig)
}
