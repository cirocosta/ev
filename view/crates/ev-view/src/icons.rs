//! Icons from Lucide, bundled into the binary and drawn in the color of
//! the text around them.

use std::borrow::Cow;

use gpui::{AssetSource, Rgba, SharedString, Styled, Svg, px, svg};

/// An icon the views use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Terminal,
    FileText,
    FilePen,
    Search,
    Folder,
    Users,
    Circle,
    CircleCheck,
    CircleAlert,
    Loader,
    ChevronRight,
    ChevronDown,
    ArrowUp,
    Copy,
    ListChecks,
    ShieldCheck,
    Square,
    Server,
    MessageQuestion,
    FlaskConical,
    FileCode,
    Check,
    X,
    Archive,
    Plus,
    ArrowUpRight,
    CircleDot,
    BellDot,
    MessageSquarePlus,
    Pencil,
    Image,
    RotateCw,
    Bell,
    CircleX,
    CircleHelp,
    WifiOff,
    Wifi,
    CheckCheck,
    CornerDownRight,
    BadgeCheck,
    Bookmark,
    Pin,
    Undo,
    Play,
    Repeat,
    Target,
    PanelRight,
}

const ICONS: [(Icon, &str, &[u8]); 47] = [
    (
        Icon::Terminal,
        "terminal",
        include_bytes!("../assets/icons/terminal.svg"),
    ),
    (
        Icon::FileText,
        "file-text",
        include_bytes!("../assets/icons/file-text.svg"),
    ),
    (
        Icon::FilePen,
        "file-pen",
        include_bytes!("../assets/icons/file-pen.svg"),
    ),
    (
        Icon::Search,
        "search",
        include_bytes!("../assets/icons/search.svg"),
    ),
    (
        Icon::Folder,
        "folder",
        include_bytes!("../assets/icons/folder.svg"),
    ),
    (
        Icon::Users,
        "users",
        include_bytes!("../assets/icons/users.svg"),
    ),
    (
        Icon::Circle,
        "circle",
        include_bytes!("../assets/icons/circle.svg"),
    ),
    (
        Icon::CircleCheck,
        "circle-check",
        include_bytes!("../assets/icons/circle-check.svg"),
    ),
    (
        Icon::CircleAlert,
        "circle-alert",
        include_bytes!("../assets/icons/circle-alert.svg"),
    ),
    (
        Icon::Loader,
        "loader",
        include_bytes!("../assets/icons/loader.svg"),
    ),
    (
        Icon::ChevronRight,
        "chevron-right",
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (
        Icon::ChevronDown,
        "chevron-down",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        Icon::ArrowUp,
        "arrow-up",
        include_bytes!("../assets/icons/arrow-up.svg"),
    ),
    (
        Icon::Copy,
        "copy",
        include_bytes!("../assets/icons/copy.svg"),
    ),
    (
        Icon::ListChecks,
        "list-checks",
        include_bytes!("../assets/icons/list-checks.svg"),
    ),
    (
        Icon::ShieldCheck,
        "shield-check",
        include_bytes!("../assets/icons/shield-check.svg"),
    ),
    (
        Icon::Square,
        "square",
        include_bytes!("../assets/icons/square.svg"),
    ),
    (
        Icon::Server,
        "server",
        include_bytes!("../assets/icons/server.svg"),
    ),
    (
        Icon::MessageQuestion,
        "message-circle-question",
        include_bytes!("../assets/icons/message-circle-question.svg"),
    ),
    (
        Icon::FlaskConical,
        "flask-conical",
        include_bytes!("../assets/icons/flask-conical.svg"),
    ),
    (
        Icon::FileCode,
        "file-code",
        include_bytes!("../assets/icons/file-code.svg"),
    ),
    (
        Icon::Check,
        "check",
        include_bytes!("../assets/icons/check.svg"),
    ),
    (Icon::X, "x", include_bytes!("../assets/icons/x.svg")),
    (
        Icon::Archive,
        "archive",
        include_bytes!("../assets/icons/archive.svg"),
    ),
    (
        Icon::Plus,
        "plus",
        include_bytes!("../assets/icons/plus.svg"),
    ),
    (
        Icon::ArrowUpRight,
        "arrow-up-right",
        include_bytes!("../assets/icons/arrow-up-right.svg"),
    ),
    (
        Icon::CircleDot,
        "circle-dot",
        include_bytes!("../assets/icons/circle-dot.svg"),
    ),
    (
        Icon::BellDot,
        "bell-dot",
        include_bytes!("../assets/icons/bell-dot.svg"),
    ),
    (
        Icon::MessageSquarePlus,
        "message-square-plus",
        include_bytes!("../assets/icons/message-square-plus.svg"),
    ),
    (
        Icon::Pencil,
        "pencil",
        include_bytes!("../assets/icons/pencil.svg"),
    ),
    (
        Icon::Image,
        "image",
        include_bytes!("../assets/icons/image.svg"),
    ),
    (
        Icon::RotateCw,
        "rotate-cw",
        include_bytes!("../assets/icons/rotate-cw.svg"),
    ),
    (
        Icon::Bell,
        "bell",
        include_bytes!("../assets/icons/bell.svg"),
    ),
    (
        Icon::CircleX,
        "circle-x",
        include_bytes!("../assets/icons/circle-x.svg"),
    ),
    (
        Icon::CircleHelp,
        "circle-help",
        include_bytes!("../assets/icons/circle-help.svg"),
    ),
    (
        Icon::WifiOff,
        "wifi-off",
        include_bytes!("../assets/icons/wifi-off.svg"),
    ),
    (
        Icon::Wifi,
        "wifi",
        include_bytes!("../assets/icons/wifi.svg"),
    ),
    (
        Icon::CheckCheck,
        "check-check",
        include_bytes!("../assets/icons/check-check.svg"),
    ),
    (
        Icon::CornerDownRight,
        "corner-down-right",
        include_bytes!("../assets/icons/corner-down-right.svg"),
    ),
    (
        Icon::BadgeCheck,
        "badge-check",
        include_bytes!("../assets/icons/badge-check.svg"),
    ),
    (
        Icon::Bookmark,
        "bookmark",
        include_bytes!("../assets/icons/bookmark.svg"),
    ),
    (Icon::Pin, "pin", include_bytes!("../assets/icons/pin.svg")),
    (
        Icon::Undo,
        "undo-2",
        include_bytes!("../assets/icons/undo-2.svg"),
    ),
    (
        Icon::Play,
        "play",
        include_bytes!("../assets/icons/play.svg"),
    ),
    (
        Icon::Repeat,
        "repeat",
        include_bytes!("../assets/icons/repeat.svg"),
    ),
    (
        Icon::Target,
        "target",
        include_bytes!("../assets/icons/target.svg"),
    ),
    (
        Icon::PanelRight,
        "panel-right",
        include_bytes!("../assets/icons/panel-right.svg"),
    ),
];

impl Icon {
    fn path(self) -> SharedString {
        let name = ICONS
            .iter()
            .find(|(icon, _, _)| *icon == self)
            .map_or("square", |(_, name, _)| name);
        format!("icons/{name}.svg").into()
    }
}

/// An icon `size` pixels square, in `color`.
pub fn icon(icon: Icon, size: f32, color: Rgba) -> Svg {
    svg()
        .path(icon.path())
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// Serves the bundled icons to GPUI.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let name = path
            .strip_prefix("icons/")
            .and_then(|p| p.strip_suffix(".svg"));
        Ok(ICONS
            .iter()
            .find(|(_, n, _)| Some(*n) == name)
            .map(|(_, _, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .map(|(_, name, _)| SharedString::from(format!("icons/{name}.svg")))
            .filter(|p| p.starts_with(path))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads() {
        for (icon, _, _) in ICONS {
            let bytes = Assets.load(&icon.path()).unwrap().unwrap();
            assert!(bytes.starts_with(b"<svg"), "{icon:?}");
        }
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }
}
