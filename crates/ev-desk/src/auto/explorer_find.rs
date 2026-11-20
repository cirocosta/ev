//! A long expanded workspace through the production Files pane and find paint.

use std::sync::Arc;

use ev_live::DirectoryListing;
use ev_protocol::FileEntry;

use crate::app::Desk;
use crate::chrome::files::Tree;

#[cfg(test)]
mod tests;

pub(super) fn pose(desk: &mut Desk) {
    desk.clear_views();
    desk.open_files_view();
    let Some(serial) = desk.views.shown else {
        return;
    };
    let Some(view) = desk.views.files_view_mut(serial) else {
        return;
    };
    let session = view.session.clone();
    view.location = "Synthetic expanded workspace · 245 rows · filename find only".into();
    view.presentation.pose_find("needle");
    let mut tree = Tree::default();
    tree.open_along(&["crates", "app", "src"]);
    tree.mark_started();
    for (path, entries) in [
        ("", vec![folder("crates"), file("README.md", "")]),
        ("crates", vec![folder("app")]),
        ("crates/app", vec![folder("src"), file("Cargo.toml", "")]),
    ] {
        tree.set_listing(path, Ok(listing(path, entries)));
    }
    let entries = (0..240)
        .map(|at| {
            let name = if at >= 180 && at % 3 == 0 {
                format!("module-{at:03}-needle-needle.rs")
            } else {
                format!("module-{at:03}.rs")
            };
            file(
                &name,
                match at % 4 {
                    0 => "M",
                    1 => "A",
                    2 => "?",
                    _ => "",
                },
            )
        })
        .collect();
    tree.set_listing("crates/app/src", Ok(listing("crates/app/src", entries)));
    desk.files.insert(session, tree);
    desk.again = true;
}

fn folder(name: &str) -> FileEntry {
    FileEntry {
        name: name.into(),
        directory: true,
        git_status: String::new(),
    }
}

fn file(name: &str, git: &str) -> FileEntry {
    FileEntry {
        name: name.into(),
        directory: false,
        git_status: git.into(),
    }
}

fn listing(path: &str, entries: Vec<FileEntry>) -> Arc<DirectoryListing> {
    Arc::new(DirectoryListing {
        path: path.into(),
        entries,
        truncated: false,
        git_deferred: false,
    })
}
