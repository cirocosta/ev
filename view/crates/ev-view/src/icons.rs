//! Icons from Lucide, bundled into the binary and drawn in the color of
//! the text around them.

use std::borrow::Cow;

use gpui::{AssetSource, Rgba, SharedString, Styled, Svg, px, svg};

/// Declares the icons: each variant of `Icon` and the Lucide file it
/// draws, so that adding an icon is one line here and its SVG in
/// `assets/icons`.
macro_rules! icons {
    ($($icon:ident => $name:literal,)*) => {
        /// An icon the views use.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Icon {
            $($icon,)*
        }

        impl Icon {
            /// Every icon, for tests.
            #[cfg(test)]
            const ALL: &[Icon] = &[$(Icon::$icon,)*];

            fn path(self) -> &'static str {
                match self {
                    $(Icon::$icon => concat!("icons/", $name, ".svg"),)*
                }
            }
        }

        /// Each icon's file name and its SVG.
        const FILES: &[(&str, &[u8])] = &[
            $(($name, include_bytes!(concat!("../assets/icons/", $name, ".svg"))),)*
        ];
    };
}

icons! {
    Terminal => "terminal",
    FileText => "file-text",
    FilePen => "file-pen",
    Search => "search",
    Folder => "folder",
    Users => "users",
    Circle => "circle",
    CircleCheck => "circle-check",
    CircleAlert => "circle-alert",
    Loader => "loader",
    ChevronRight => "chevron-right",
    ChevronDown => "chevron-down",
    ArrowUp => "arrow-up",
    Copy => "copy",
    GitFork => "git-fork",
    ListChecks => "list-checks",
    ShieldCheck => "shield-check",
    Square => "square",
    Server => "server",
    MessageQuestion => "message-circle-question",
    FlaskConical => "flask-conical",
    FileCode => "file-code",
    Check => "check",
    X => "x",
    Archive => "archive",
    Plus => "plus",
    ArrowUpRight => "arrow-up-right",
    ExternalLink => "external-link",
    CircleDot => "circle-dot",
    BellDot => "bell-dot",
    MessageSquarePlus => "message-square-plus",
    Pencil => "pencil",
    Image => "image",
    Globe => "globe",
    RotateCw => "rotate-cw",
    Bell => "bell",
    CircleX => "circle-x",
    CircleHelp => "circle-help",
    Info => "info",
    WifiOff => "wifi-off",
    Wifi => "wifi",
    CheckCheck => "check-check",
    CornerDownRight => "corner-down-right",
    BadgeCheck => "badge-check",
    Bookmark => "bookmark",
    Pin => "pin",
    Undo => "undo-2",
    Play => "play",
    Repeat => "repeat",
    Target => "target",
    PanelLeft => "panel-left",
    PanelRight => "panel-right",
    FoldVertical => "fold-vertical",
    UnfoldVertical => "unfold-vertical",
    ChartGantt => "chart-gantt",
    Mic => "mic",
    MicOff => "mic-off",
    AudioLines => "audio-lines",
    Trash => "trash-2",
    Plug => "plug",
    Ticket => "ticket",
}

impl Icon {
    /// The disclosure chevron: down while open, right while closed.
    pub fn chevron(open: bool) -> Self {
        if open {
            Self::ChevronDown
        } else {
            Self::ChevronRight
        }
    }
}

/// An icon `size` pixels square, in `color`.
pub fn icon(icon: Icon, size: f32, color: Rgba) -> Svg {
    svg()
        .path(SharedString::new_static(icon.path()))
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
        Ok(FILES
            .iter()
            .find(|(n, _)| Some(*n) == name)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .map(|(name, _)| SharedString::from(format!("icons/{name}.svg")))
            .filter(|p| p.starts_with(path))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads() {
        for icon in Icon::ALL {
            let bytes = Assets.load(icon.path()).unwrap().unwrap();
            assert!(bytes.starts_with(b"<svg"), "{icon:?}");
        }
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }
}
