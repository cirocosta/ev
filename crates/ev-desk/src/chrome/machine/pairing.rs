//! Phone pairing, shown only while requested on the machine page.

use ev_client::pairing::{self, AddressError, Target};
use ev_draw::color::Rgba;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_ui::{Edges, Id, PaintCx, Sizing, Style, Ui};

use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::page_shell;
use crate::theme::{Styles, Type, bleed, role, space};

const QR_SIZE: f32 = 224.0;
const QUIET: i32 = 4;

pub(crate) struct Lookup {
    pub slot: ev_live::Slot<Panel>,
    pub shown: std::sync::Arc<Panel>,
    pub generation: u64,
    pub visible: bool,
    pub reveal_until: Option<ev_host::Time>,
    pub _cancel: tokio_util::sync::DropGuard,
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.slot.watch(false);
    }
}

pub(crate) enum Panel {
    Loading,
    Unavailable(&'static str),
    Code(Code),
}

pub(crate) struct Code {
    address: String,
    sensitive: bool,
    note: &'static str,
    size: f32,
    // horizontal runs rather than one draw instance per dark module
    runs: Vec<Rect>,
}

impl Panel {
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    // QR module coordinates are bounded by the QR version
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn for_target(target: Target) -> Self {
        let url = match target.url() {
            Ok(url) => url,
            Err(AddressError::Invalid) => {
                return Self::Unavailable("This machine has no valid HTTP address for a phone.");
            }
            Err(AddressError::Loopback) => {
                return Self::Unavailable(
                    "This address listens on loopback only. A phone cannot reach it.",
                );
            }
            Err(AddressError::Wildcard) => {
                return Self::Unavailable(
                    "The server listens on all interfaces. Bind a specific reachable address or use a tailnet to pair.",
                );
            }
        };
        let Ok(qr) = pairing::matrix(&target.address, &target.token) else {
            return Self::Unavailable("The address and token are too long for a QR code.");
        };
        let note = match (target.token.is_empty(), url.scheme()) {
            (false, "http") => {
                "Anyone who sees the code gets the token. Off a tailnet, the connection uses plain HTTP."
            }
            (true, "http") => {
                "No token is included. Off a tailnet, the connection uses plain HTTP."
            }
            (false, _) => "Anyone who sees the code gets the token. The connection uses HTTPS.",
            (true, _) => "No token is included. The connection uses HTTPS.",
        };
        let mut runs = Vec::new();
        for y in 0..qr.size() {
            let mut start = None;
            for x in 0..=qr.size() {
                if qr.get_module(x, y) {
                    start.get_or_insert(x);
                } else if let Some(left) = start.take() {
                    runs.push(Rect::new(
                        (left + QUIET) as f32,
                        (y + QUIET) as f32,
                        (x - left) as f32,
                        1.0,
                    ));
                }
            }
        }
        Self::Code(Code {
            address: target.address,
            sensitive: !target.token.is_empty(),
            note,
            size: (qr.size() + 2 * QUIET) as f32,
            runs,
        })
    }

    pub(super) fn declare(
        &self,
        ui: &mut Ui,
        styles: &Styles,
        revealed: bool,
    ) -> (Option<Id>, bool) {
        let mut node = None;
        let mut show = false;
        let panel = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .padding(Edges::xy(bleed::CHROME, space::S8))
            .fill(ev_draw::color::Paint::indexed(role::FILL_1));
        let caption = page_shell::typed(styles, Type::CAPTION, role::TEXT_2);
        ui.container(Id::new("phone-pairing"), &panel, |ui| match self {
            Self::Loading => ui.label(Id::new("status"), "Finding phone address…", &caption, true),
            Self::Unavailable(reason) => ui.label(Id::new("status"), reason, &caption, true),
            Self::Code(code) => {
                if !code.sensitive || revealed {
                    let id = Id::new("qr");
                    node = Some(ui.scoped(id));
                    let size = Style::row().size(Sizing::Fixed(QR_SIZE), Sizing::Fixed(QR_SIZE));
                    ui.container(id, &size, |_| {});
                }
                ui.label(Id::new("address"), &code.address, &caption, true);
                ui.label(Id::new("note"), code.note, &caption, true);
                if code.sensitive && !revealed {
                    show = button(
                        ui,
                        styles,
                        None,
                        Id::new("show"),
                        Button::new(Kind::Ghost, "Show code"),
                    );
                }
            }
        });
        (node, show)
    }

    pub(crate) fn paint(&self, cx: &mut PaintCx, rect: Rect, clip: Rect) {
        let Self::Code(code) = self else { return };
        let scale = cx.scale().0;
        let module = (rect.w.min(rect.h) * scale / code.size).floor() / scale;
        if module <= 0.0 {
            return;
        }
        let size = module * code.size;
        let x = (rect.x * scale).round() / scale;
        let y = (rect.y * scale).round() / scale;
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(Point::default(), clip, 1.0));
        frame.mid(
            Instance::quad(Rect::new(x, y, size, size), Rgba::hex(0xffff_ffff).into()),
            slot,
        );
        for run in &code.runs {
            frame.mid(
                Instance::quad(
                    Rect::new(
                        x + run.x * module,
                        y + run.y * module,
                        run.w * module,
                        module,
                    ),
                    Rgba::hex(0x0000_00ff).into(),
                ),
                slot,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(address: &str) -> Panel {
        Panel::for_target(Target {
            address: address.into(),
            token: "test-token".into(),
        })
    }

    #[test]
    fn loopback_does_not_produce_a_code() {
        for address in [
            "http://127.0.0.1:7000",
            "http://127.4.5.6",
            "http://[::1]",
            "http://[::ffff:127.0.0.1]",
            "http://localhost.",
        ] {
            assert!(
                matches!(panel(address), Panel::Unavailable(reason) if reason.contains("loopback")),
                "{address}"
            );
        }
    }

    #[test]
    fn wildcard_is_not_a_destination_but_a_lan_address_is() {
        assert!(matches!(
            panel("http://0.0.0.0:7000"),
            Panel::Unavailable(_)
        ));
        assert!(matches!(panel("http://192.0.2.1:7000"), Panel::Code(_)));
    }
}
