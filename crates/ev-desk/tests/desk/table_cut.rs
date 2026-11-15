//! A cut never strands a table's header: whatever the height of the
//! prose before a table, the preview of an older answer does not end on
//! the header or on the first body row.

use crate::common;

use common::{Rig, journal};
use ev_desk::feed::clip::ClipKind;
use ev_live::RowBody;
use ev_live::row::model::{BlockKind, Role};

fn table() -> &'static str {
    "| file | lines |\n| --- | ---: |\n| a.rs | 1 |\n| b.rs | 2 |\n| c.rs | 3 |\n| d.rs | 4 |"
}

#[test]
fn the_preview_of_an_older_answer_never_ends_on_a_tables_header_or_first_row() {
    for paragraphs in 3..=14 {
        let prose = (1..=paragraphs)
            .map(|k| format!("paragraph {k} with a line of some length"))
            .collect::<Vec<_>>()
            .join("\n\n");
        let answer = format!(
            "{prose}\n\n{}\n\nand after the table a closing line",
            table()
        );
        let mut rig = Rig::with_journal(&journal(&[("first", &answer), ("second", "short")]));
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_to_top();
        rig.nudge();
        rig.nudge();
        let rows: Vec<(u64, Option<(bool, bool)>)> = rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .rows
            .iter()
            .filter_map(|r| match &*r.body {
                RowBody::Text(t) if t.role == Role::Answer => Some((
                    r.id.0,
                    match t.kind {
                        BlockKind::TableRow { header, .. } => Some((header, true)),
                        _ => None,
                    },
                )),
                _ => None,
            })
            .collect();
        let cut = rows.iter().position(|&(id, _)| {
            matches!(
                rig.desk().feed().expect("feed").clip_of(id).map(|c| c.kind),
                Some(ClipKind::Cut { .. })
            )
        });
        let Some(cut) = cut else { continue };
        // the rows of the table before the cut row (included)
        let mut shown_header = false;
        let mut bodies = 0;
        for &(_, kind) in &rows[..=cut] {
            match kind {
                Some((true, _)) => {
                    shown_header = true;
                    bodies = 0;
                }
                Some((false, _)) => bodies += 1,
                None => {
                    shown_header = false;
                    bodies = 0;
                }
            }
        }
        assert!(
            !shown_header || bodies >= 2,
            "{paragraphs} paragraphs: the preview ends on a table with {bodies} body rows"
        );
    }
}
