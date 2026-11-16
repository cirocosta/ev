//! the actual recovery action must open the matching provider page.

use crate::common::{credentials, screen};
use ev_desk::{feed::hit::Hit, settings::Tab};
use ev_live::RowBody;

#[test]
fn clicking_current_credential_recovery_opens_providers_instead_of_general() {
    let mut rig = credentials::rig(false, false);
    rig.resize(640.0, 800.0);
    assert!(!rig.desk().settings_open());
    assert_eq!(rig.desk().settings_tab(), Tab::General);
    let (index, id) = screen::rows_where(
        &mut rig,
        |b| matches!(b, RowBody::TurnEnd(e) if e.missing_key.is_some()),
    )[0];
    screen::reveal(&mut rig, id);
    let row = screen::painted(&mut rig, id);
    assert!(row.has("Open connection settings") && row.has("Worked for"));
    let (x, y) =
        screen::hit_point(&mut rig, id, Hit::OpenSettings).expect("current prepared recovery hit");
    assert_eq!(
        rig.desk()
            .feed()
            .expect("feed")
            .snapshot()
            .rows
            .get(index)
            .expect("end")
            .id
            .0,
        id
    );
    rig.click(x, y);
    assert!(rig.desk().settings_open(), "the real hit opened Settings");
    eprintln!(
        "actual current recovery click: Settings open, tab={:?}",
        rig.desk().settings_tab()
    );
    assert_eq!(
        rig.desk().settings_tab(),
        Tab::Providers,
        "credential recovery opens Providers"
    );
}
