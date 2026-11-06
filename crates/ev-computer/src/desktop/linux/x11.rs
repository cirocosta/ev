//! Explicit XTEST input and visible-region capture with conservative window correlation.
use super::super::{Failure, Node, Request, Result};
use serde_json::{Value, json};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{self, AtomEnum, ConnectionExt as _, ImageFormat, MapState},
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};
fn error(_: impl std::fmt::Display) -> Failure {
    Failure::new("ACTION_FAILED", "X11 request failed")
}
struct X {
    connection: RustConnection,
    root: u32,
    width: u16,
    height: u16,
}
impl X {
    fn new() -> Result<Self> {
        if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") {
            return Err(Failure::new(
                "UNSUPPORTED",
                "global Wayland input/capture is unavailable; no portal session was requested",
            ));
        }
        let (connection, screen) = x11rb::connect(None)
            .map_err(|_| Failure::new("NO_DESKTOP", "X11 DISPLAY unavailable"))?;
        let root = &connection.setup().roots[screen];
        let (root, width, height) = (root.root, root.width_in_pixels, root.height_in_pixels);
        Ok(Self {
            connection,
            root,
            width,
            height,
        })
    }
    fn atom(&self, name: &[u8]) -> Result<u32> {
        Ok(self
            .connection
            .intern_atom(false, name)
            .map_err(error)?
            .reply()
            .map_err(error)?
            .atom)
    }
    fn property(&self, window: u32, name: &[u8], maximum: u32) -> Result<xproto::GetPropertyReply> {
        let response = self
            .connection
            .get_property(false, window, self.atom(name)?, AtomEnum::ANY, 0, maximum)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        if response.bytes_after != 0 {
            return Err(Failure::new("LIMIT_EXCEEDED", "X11 property exceeds limit"));
        }
        Ok(response)
    }
    fn correlate(&self, node: &Node, pid: u32) -> Result<u32> {
        let windows = self.property(self.root, b"_NET_CLIENT_LIST_STACKING", 256)?;
        let mut matched = Vec::new();
        for window in windows.value32().into_iter().flatten() {
            let owner = self.property(window, b"_NET_WM_PID", 1)?;
            if owner.value32().and_then(|mut p| p.next()) != Some(pid) {
                continue;
            }
            let title = self.property(window, b"_NET_WM_NAME", 128)?;
            let title = String::from_utf8_lossy(&title.value);
            let geometry = self
                .connection
                .get_geometry(window)
                .map_err(error)?
                .reply()
                .map_err(error)?;
            let point = self
                .connection
                .translate_coordinates(window, self.root, 0, 0)
                .map_err(error)?
                .reply()
                .map_err(error)?;
            let extents = self.property(window, b"_NET_FRAME_EXTENTS", 4)?;
            let extents: Vec<u32> = extents.value32().into_iter().flatten().collect();
            let (left, right, top, bottom) = if extents.len() == 4 {
                (extents[0], extents[1], extents[2], extents[3])
            } else {
                (0, 0, 0, 0)
            };
            let same = |x: f64, y: f64, width: f64, height: f64| {
                (x - node.bounds.x).abs() <= 1.0
                    && (y - node.bounds.y).abs() <= 1.0
                    && (width - node.bounds.width).abs() <= 1.0
                    && (height - node.bounds.height).abs() <= 1.0
            };
            let client = same(
                f64::from(point.dst_x),
                f64::from(point.dst_y),
                f64::from(geometry.width),
                f64::from(geometry.height),
            );
            let frame = same(
                f64::from(point.dst_x) - f64::from(left),
                f64::from(point.dst_y) - f64::from(top),
                f64::from(geometry.width) + f64::from(left) + f64::from(right),
                f64::from(geometry.height) + f64::from(top) + f64::from(bottom),
            );
            if title == node.title && (client || frame) {
                matched.push(window);
            }
        }
        match matched.as_slice() {
            [window] => Ok(*window),
            [] => Err(Failure::new(
                "WINDOW_NOT_FOUND",
                "cannot correlate accessible window with visible X11 client geometry",
            )),
            _ => Err(Failure::new(
                "AMBIGUOUS",
                "multiple X11 windows match target",
            )),
        }
    }
    fn visible(&self, target: u32, rect: crate::Rect) -> Result<()> {
        if self
            .connection
            .get_window_attributes(target)
            .map_err(error)?
            .reply()
            .map_err(error)?
            .map_state
            != MapState::VIEWABLE
        {
            return Err(Failure::new(
                "WINDOW_NOT_FOUND",
                "target minimized or unmapped",
            ));
        }
        let mut frame = target;
        for _ in 0..16 {
            let parent = self
                .connection
                .query_tree(frame)
                .map_err(error)?
                .reply()
                .map_err(error)?
                .parent;
            if parent == self.root {
                break;
            }
            frame = parent;
        }
        let list = self
            .connection
            .query_tree(self.root)
            .map_err(error)?
            .reply()
            .map_err(error)?
            .children;
        if list.len() > 512 {
            return Err(Failure::new(
                "LIMIT_EXCEEDED",
                "too many root X11 windows for occlusion check",
            ));
        }
        let mut above = false;
        for window in list {
            if window == frame {
                above = true;
                continue;
            }
            let attr = self
                .connection
                .get_window_attributes(window)
                .map_err(error)?
                .reply()
                .map_err(error)?;
            if !above
                || attr.map_state != MapState::VIEWABLE
                || attr.class == xproto::WindowClass::INPUT_ONLY
            {
                continue;
            }
            let geometry = self
                .connection
                .get_geometry(window)
                .map_err(error)?
                .reply()
                .map_err(error)?;
            let point = self
                .connection
                .translate_coordinates(window, self.root, 0, 0)
                .map_err(error)?
                .reply()
                .map_err(error)?;
            if f64::from(point.dst_x) < rect.x + rect.width
                && f64::from(point.dst_y) < rect.y + rect.height
                && f64::from(point.dst_x) + f64::from(geometry.width) > rect.x
                && f64::from(point.dst_y) + f64::from(geometry.height) > rect.y
            {
                return Err(Failure::new(
                    "ACTION_FAILED",
                    "target region covered by another X11 window or overlay",
                ));
            }
        }
        if !above {
            return Err(Failure::new(
                "WINDOW_NOT_FOUND",
                "target frame absent from root stacking order",
            ));
        }
        Ok(())
    }
    fn event(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.connection
            .xtest_fake_input(kind, detail, 0, self.root, x, y, 0)
            .map_err(error)?
            .check()
            .map_err(error)
    }
    fn modifier_mask(&self, symbol: u32) -> Result<u16> {
        let Ok((code, _)) = self.key(symbol) else {
            return Ok(0);
        };
        let mapping = self
            .connection
            .get_modifier_mapping()
            .map_err(error)?
            .reply()
            .map_err(error)?;
        let width = mapping.keycodes.len() / 8;
        if width == 0 {
            return Ok(0);
        }
        Ok(mapping
            .keycodes
            .chunks_exact(width)
            .enumerate()
            .filter(|(_, keys)| keys.contains(&code))
            .fold(0, |mask, (index, _)| mask | (1 << index)))
    }
    fn key(&self, symbol: u32) -> Result<(u8, bool)> {
        let setup = self.connection.setup();
        let count = setup.max_keycode - setup.min_keycode + 1;
        let mapping = self
            .connection
            .get_keyboard_mapping(setup.min_keycode, count)
            .map_err(error)?
            .reply()
            .map_err(error)?;
        let columns = usize::from(mapping.keysyms_per_keycode);
        for (index, row) in mapping.keysyms.chunks(columns).enumerate() {
            for (column, candidate) in row.iter().take(2).enumerate() {
                if *candidate == symbol {
                    return Ok((
                        setup.min_keycode + u8::try_from(index).map_err(error)?,
                        column == 1,
                    ));
                }
            }
        }
        Err(Failure::new(
            "UNSUPPORTED",
            "character/key absent from X11 keyboard map; physical_type supports mapped ASCII only",
        ))
    }
}
pub(super) fn act(request: &Request, target: Option<(&Node, u32)>) -> Result<Value> {
    let x = X::new()?;
    let action = request.action();
    let mut dispatched = false;
    let result = (|| -> Result<Value> {
        if action == "focus_window" {
            let (node, pid) = target.ok_or_else(|| Failure::invalid("focus requires window"))?;
            let window = x.correlate(node, pid)?;
            let event = xproto::ClientMessageEvent::new(
                32,
                window,
                x.atom(b"_NET_ACTIVE_WINDOW")?,
                [2, 0, 0, 0, 0],
            );
            dispatched = true;
            x.connection
                .send_event(
                    false,
                    x.root,
                    xproto::EventMask::SUBSTRUCTURE_REDIRECT
                        | xproto::EventMask::SUBSTRUCTURE_NOTIFY,
                    event,
                )
                .map_err(error)?
                .check()
                .map_err(error)?;
            x.connection.flush().map_err(error)?;
            return Ok(
                json!({"delivery":"delivered_unverified","retry_safe":false,"mechanism":"EWMH _NET_ACTIVE_WINDOW"}),
            );
        }
        if action == "close_app" {
            let (node, pid) = target.ok_or_else(|| Failure::invalid("close requires window"))?;
            let window = x.correlate(node, pid)?;
            let delete = x.atom(b"WM_DELETE_WINDOW")?;
            let protocols = x.property(window, b"WM_PROTOCOLS", 64)?;
            if !protocols
                .value32()
                .is_some_and(|mut p| p.any(|a| a == delete))
            {
                return Err(Failure::new(
                    "UNSUPPORTED",
                    "window has no graceful close protocol",
                ));
            }
            let event = xproto::ClientMessageEvent::new(
                32,
                window,
                x.atom(b"WM_PROTOCOLS")?,
                [delete, 0, 0, 0, 0],
            );
            dispatched = true;
            x.connection
                .send_event(false, window, xproto::EventMask::NO_EVENT, event)
                .map_err(error)?
                .check()
                .map_err(error)?;
            return Ok(
                json!({"scope":"window","mechanism":"WM_DELETE_WINDOW","delivery":"delivered_unverified","retry_safe":false}),
            );
        }
        Err(Failure::new(
            "UNSUPPORTED",
            "unsupported X11 lifecycle action",
        ))
    })();
    result.map_err(|e| if dispatched { e.uncertain() } else { e })
}
#[allow(clippy::too_many_lines)] // validate the complete input plan before any event is posted.
pub(super) fn prepare(request: &Request, target: Option<(&Node, u32)>) -> Result<Value> {
    let x = X::new()?;
    let action = request.action();
    let original_mask = u16::from(
        x.connection
            .query_pointer(x.root)
            .map_err(error)?
            .reply()
            .map_err(error)?
            .mask,
    );
    let caps = x.modifier_mask(0xffe5)?;
    let locks = caps | x.modifier_mask(0xff7f)?;
    let mut events = Vec::<(u8, u8, i16, i16)>::new();
    if action == "press" || action == "physical_type" {
        // keyboard events land on the focused window, so a named target must own
        // focus before the first key down; without the field behavior is unchanged.
        if let Some((node, pid)) = target {
            let window = x.correlate(node, pid)?;
            let active = x
                .property(x.root, b"_NET_ACTIVE_WINDOW", 1)?
                .value32()
                .and_then(|mut ids| ids.next());
            if active != Some(window) {
                let reason = match active {
                    Some(active) => format!("target window is not focused (active X11 window {active:#x}); retry only after re-verifying focus"),
                    None => "cannot verify focus: no window manager active window; retry only after re-verifying focus".to_string(),
                };
                return Err(Failure::new("ACTION_FAILED", reason));
            }
        }
        let mut chords = Vec::<Vec<u32>>::new();
        if action == "physical_type" {
            for character in request.string("text").chars() {
                if !character.is_ascii()
                    || character.is_ascii_control() && !['\n', '\t'].contains(&character)
                {
                    return Err(Failure::new(
                        "UNSUPPORTED",
                        "X11 physical_type supports mapped printable ASCII, Tab and newline; semantic text supports Unicode",
                    ));
                }
                chords.push(vec![match character {
                    '\n' => 0xff0d,
                    '\t' => 0xff09,
                    _ => u32::from(character),
                }]);
            }
        } else {
            let mut keys = Vec::new();
            for part in request.string("key").to_lowercase().split('+') {
                let symbol = match part {
                    "ctrl" | "control" => 0xffe3,
                    "shift" => 0xffe1,
                    "alt" | "option" => 0xffe9,
                    "cmd" => 0xffeb,
                    "enter" => 0xff0d,
                    "tab" => 0xff09,
                    "escape" => 0xff1b,
                    "space" => 0x20,
                    "backspace" => 0xff08,
                    "delete" => 0xffff,
                    "left" => 0xff51,
                    "up" => 0xff52,
                    "right" => 0xff53,
                    "down" => 0xff54,
                    "home" => 0xff50,
                    "end" => 0xff57,
                    "pageup" => 0xff55,
                    "pagedown" => 0xff56,
                    s if s.len() == 1 => u32::from(s.as_bytes()[0]),
                    s if s.starts_with('f') => 0xffbd + s[1..].parse::<u32>().map_err(error)?,
                    _ => return Err(Failure::new("UNSUPPORTED", "unmapped key")),
                };
                keys.push(symbol);
            }
            chords.push(keys);
        }
        let shift = x.key(0xffe1)?.0;
        for chord in chords {
            let mut downs = Vec::new();
            for symbol in chord {
                let (code, mut needs_shift) = x.key(symbol)?;
                if action == "physical_type"
                    && original_mask & caps != 0
                    && char::from_u32(symbol).is_some_and(|c| c.is_ascii_alphabetic())
                {
                    needs_shift = !needs_shift;
                }
                if needs_shift && !downs.contains(&shift) {
                    events.push((2, shift, 0, 0));
                    downs.push(shift);
                }
                events.push((2, code, 0, 0));
                downs.push(code);
            }
            for code in downs.into_iter().rev() {
                events.push((3, code, 0, 0));
            }
        }
    } else if action == "physical_drag" {
        // a drag plans the whole gesture before any event: the anchor is verified
        // like a click point and every waypoint is checked against the screen,
        // because a silently misplanned move would drag the wrong surface.
        let (node, pid) =
            target.ok_or_else(|| Failure::invalid("window-local drag requires window"))?;
        let points = request.points()?;
        let (mut px, mut py) = (points[0].x, points[0].y);
        if px < 0.0 || py < 0.0 || px >= node.bounds.width || py >= node.bounds.height {
            return Err(Failure::invalid("drag anchor outside target window"));
        }
        let window = x.correlate(node, pid)?;
        x.visible(window, node.bounds)?;
        px += node.bounds.x;
        py += node.bounds.y;
        if px < 0.0 || py < 0.0 || px >= f64::from(x.width) || py >= f64::from(x.height) {
            return Err(Failure::invalid("drag anchor outside X11 screen"));
        }
        let screen = |point: crate::Point| (point.x + node.bounds.x, point.y + node.bounds.y);
        #[allow(clippy::cast_possible_truncation)]
        let truncate = |x: f64| x as i16;
        events.push((6, 0, truncate(px), truncate(py)));
        events.push((4, 1, truncate(px), truncate(py)));
        for point in &points[1..] {
            let (sx, sy) = screen(*point);
            if sx < 0.0 || sy < 0.0 || sx >= f64::from(x.width) || sy >= f64::from(x.height) {
                return Err(Failure::invalid("drag waypoint outside X11 screen"));
            }
            events.push((6, 0, truncate(sx), truncate(sy)));
        }
        let (sx, sy) = screen(points[points.len() - 1]);
        events.push((5, 1, truncate(sx), truncate(sy)));
    } else {
        let mut px = request.fields["x"].as_f64().unwrap_or(0.0);
        let mut py = request.fields["y"].as_f64().unwrap_or(0.0);
        if request.string("space") == "window" {
            let (node, pid) =
                target.ok_or_else(|| Failure::invalid("window-local input requires window"))?;
            if px < 0.0 || py < 0.0 || px >= node.bounds.width || py >= node.bounds.height {
                return Err(Failure::invalid("point outside target window"));
            }
            let window = x.correlate(node, pid)?;
            x.visible(window, node.bounds)?;
            px += node.bounds.x;
            py += node.bounds.y;
        }
        if px < 0.0 || py < 0.0 || px >= f64::from(x.width) || py >= f64::from(x.height) {
            return Err(Failure::invalid("point outside X11 screen"));
        }
        #[allow(clippy::cast_possible_truncation)]
        let (px, py) = (px as i16, py as i16);
        events.push((6, 0, px, py));
        let button = if action == "physical_click" {
            if request.string("button") == "right" {
                3
            } else {
                1
            }
        } else {
            match request.string("direction") {
                "up" => 4,
                "down" => 5,
                "left" => 6,
                _ => 7,
            }
        };
        for _ in 0..request.number(
            if action == "physical_click" {
                "count"
            } else {
                "steps"
            },
            1,
        ) {
            events.push((4, button, px, py));
            events.push((5, button, px, py));
        }
    }
    // validate every key before dispatch and reject interference from existing held input.
    let keyboard = x
        .connection
        .query_keymap()
        .map_err(error)?
        .reply()
        .map_err(error)?;
    let pointer = x
        .connection
        .query_pointer(x.root)
        .map_err(error)?
        .reply()
        .map_err(error)?;
    if u16::from(pointer.mask) != original_mask {
        return Err(Failure::new(
            "ACTION_FAILED",
            "keyboard lock/modifier state changed while planning input",
        ));
    }
    if keyboard.keys.iter().any(|b| *b != 0) || u16::from(pointer.mask) & !locks != 0 {
        return Err(Failure::new(
            "ACTION_FAILED",
            "release held keys/buttons or latched non-lock modifiers before XTEST input",
        ));
    }
    serde_json::to_value(events).map_err(error)
}
/// the global probe behind release_input: held buttons from the pointer
/// mask (bits 8..=15 cover X buttons 1..=8, including the horizontal scroll
/// buttons 6/7 ev itself posts), held modifiers from the same rows `prepare`
/// rejects, and other pressed keys from the keymap. Residual mask bits no
/// control accounts for are reported as `unmatched_bits` so stranded state
/// cannot read as a clean desktop. Linux v1 releases buttons and modifiers
/// only; other held keys are reported conservatively, never released.
pub(super) fn held() -> Result<Value> {
    let x = X::new()?;
    let pointer = x
        .connection
        .query_pointer(x.root)
        .map_err(error)?
        .reply()
        .map_err(error)?;
    let mask = u16::from(pointer.mask);
    let keyboard = x
        .connection
        .query_keymap()
        .map_err(error)?
        .reply()
        .map_err(error)?;
    let caps = x.modifier_mask(0xffe5)?;
    let locks = caps | x.modifier_mask(0xff7f)?;
    let mapping = x
        .connection
        .get_modifier_mapping()
        .map_err(error)?
        .reply()
        .map_err(error)?;
    let setup = x.connection.setup();
    let min = u16::from(setup.min_keycode);
    if usize::from(u16::from(setup.max_keycode) - min + 1) > keyboard.keys.len() * 8 {
        return Err(Failure::new("LIMIT_EXCEEDED", "X11 keymap exceeds bounds"));
    }
    let width = mapping.keycodes.len() / 8;
    // X modifier rows: shift, lock, control and mod1..mod5; names follow the
    // chord mapping prepare uses for alt and cmd.
    let names = [
        "shift", "lock", "control", "alt", "mod2", "mod3", "cmd", "mod5",
    ];
    let pressed = |code: u8| -> bool {
        let bit = usize::from(u16::from(code) - min);
        keyboard.keys[bit / 8] & (1u8 << (bit % 8)) != 0
    };
    let row_of = |code: u8| -> Option<usize> {
        if width == 0 {
            return None;
        }
        mapping
            .keycodes
            .chunks_exact(width)
            .position(|keys| keys.contains(&code))
    };
    let mut modifiers = Vec::<&str>::new();
    let mut modifier_keys = Vec::<u16>::new();
    let mut keys = Vec::<u16>::new();
    let mut rows = 0u16;
    for code in setup.min_keycode..=setup.max_keycode {
        if !pressed(code) {
            continue;
        }
        match row_of(code) {
            Some(row) if (1u16 << row) & locks == 0 => {
                modifiers.push(names[row]);
                modifier_keys.push(u16::from(code));
                rows |= 1u16 << row;
            }
            // a pressed key outside the released modifier rows: lock keys and
            // plain keys alike are conservative v1 reports, never released.
            _ => keys.push(u16::from(code)),
        }
    }
    let (buttons, unmatched) = split_mask(mask, locks, rows);
    Ok(
        json!({"modifiers":modifiers,"modifier_keys":modifier_keys,"buttons":buttons,"unmatched_bits":unmatched,"keys":keys,"pointer":{"x":f64::from(pointer.root_x),"y":f64::from(pointer.root_y)}}),
    )
}

/// splits the pointer mask into releasable X button numbers and residual
/// bits no control accounts for. Mask bits 8..=15 are buttons 1..=8,
/// including the horizontal scroll buttons 6/7 ev itself posts; lock masks
/// stay excluded, and a pressed modifier row accounts its own mask bit, so
/// a residual bit is latched state no release can clear.
fn split_mask(mask: u16, locks: u16, rows: u16) -> (Vec<u64>, Vec<u64>) {
    let mut buttons = Vec::new();
    let mut unmatched = Vec::new();
    for bit in 0..=15u16 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        if (8..=15).contains(&bit) {
            buttons.push(u64::from(bit - 7));
        } else if locks & (1 << bit) == 0 && rows & (1 << bit) == 0 {
            unmatched.push(u64::from(bit));
        }
    }
    (buttons, unmatched)
}
pub(super) fn post(input: &crate::Input, target: Option<(&Node, u32)>) -> Result<Value> {
    let x = X::new()?;
    if let Some((node, pid)) = target {
        let window = x.correlate(node, pid)?;
        x.visible(window, node.bounds)?;
        // keyboard events carry no meaningful point: the expected-window guard
        // ran in prepare, so containment would only compare the idle (0,0) point.
        if !matches!(input.kind.as_str(), "key_down" | "key_up")
            && !node.bounds.contains(input.point)
        {
            return Err(Failure::new(
                "STALE_REF",
                "input point no longer belongs to target window",
            ));
        }
    }
    let kind = match input.kind.as_str() {
        "key_down" => 2,
        "key_up" => 3,
        "down" => 4,
        "up" => 5,
        "move" => 6,
        _ => return Err(Failure::invalid("unsupported XTEST event")),
    };
    let detail = if kind == 2 || kind == 3 {
        u8::try_from(input.key).map_err(error)?
    } else {
        u8::try_from(input.button).map_err(error)?
    };
    #[allow(clippy::cast_possible_truncation)]
    x.event(kind, detail, input.point.x as i16, input.point.y as i16)
        .map_err(Failure::uncertain)?;
    Ok(json!({"delivery":"delivered_unverified","retry_safe":false}))
}
#[allow(clippy::too_many_lines)] // keep capture geometry, pixels and revalidation in one transaction.
pub(super) fn capture(target: Option<(&Node, u32)>, path: &str) -> Result<Value> {
    use image::ImageEncoder;
    let x = X::new()?;
    let (rect, window) = if let Some((node, pid)) = target {
        let window = x.correlate(node, pid)?;
        x.visible(window, node.bounds)?;
        (node.bounds, Some(window))
    } else {
        (
            crate::Rect {
                x: 0.0,
                y: 0.0,
                width: f64::from(x.width),
                height: f64::from(x.height),
            },
            None,
        )
    };
    if rect.x < 0.0
        || rect.y < 0.0
        || rect.x + rect.width > f64::from(x.width)
        || rect.y + rect.height > f64::from(x.height)
        || rect.width * rect.height > 16_000_000.0
    {
        return Err(Failure::new(
            "LIMIT_EXCEEDED",
            "capture rectangle outside screen or exceeds 16 megapixels",
        ));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (px, py, width, height) = (
        rect.x as i16,
        rect.y as i16,
        rect.width as u16,
        rect.height as u16,
    );
    let image = x
        .connection
        .get_image(
            ImageFormat::Z_PIXMAP,
            x.root,
            px,
            py,
            width,
            height,
            u32::MAX,
        )
        .map_err(error)?
        .reply()
        .map_err(error)?;
    if let Some(window) = window {
        x.visible(window, rect)?;
        let (node, pid) =
            target.ok_or_else(|| Failure::new("INTERNAL", "capture target missing"))?;
        if x.correlate(node, pid)? != window {
            return Err(Failure::new("STALE_REF", "capture geometry changed"));
        }
    }
    let setup = x.connection.setup();
    let format = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == image.depth)
        .ok_or_else(|| Failure::new("UNSUPPORTED", "unknown X11 pixel format"))?;
    if format.bits_per_pixel != 32 || setup.image_byte_order != xproto::ImageOrder::LSB_FIRST {
        return Err(Failure::new(
            "UNSUPPORTED",
            "capture requires 32-bit little-endian X11 pixels",
        ));
    }
    let visual = setup
        .roots
        .iter()
        .flat_map(|s| s.allowed_depths.iter())
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.visual_id == image.visual)
        .ok_or_else(|| Failure::new("UNSUPPORTED", "unknown X11 visual"))?;
    if (visual.red_mask, visual.green_mask, visual.blue_mask) != (0x00ff_0000, 0x0000_ff00, 0xff) {
        return Err(Failure::new("UNSUPPORTED", "unsupported X11 RGB masks"));
    }
    if image.data.len() != usize::from(width) * usize::from(height) * 4 {
        return Err(Failure::new("ACTION_FAILED", "unexpected X11 image stride"));
    }
    let mut rgba = Vec::with_capacity(image.data.len());
    for pixel in image.data.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &rgba,
            u32::from(width),
            u32::from(height),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(error)?;
    if png.len() > 16 << 20 {
        return Err(Failure::new(
            "LIMIT_EXCEEDED",
            "capture exceeds encoded limit",
        ));
    }
    std::fs::write(path, png).map_err(error)?;
    Ok(
        json!({"scope":if target.is_some() {"visible_screen_region"} else {"desktop"},"origin":{"x":px,"y":py},"logical_width":width,"logical_height":height,"pixels_per_point_x":1,"pixels_per_point_y":1,"coordinate_space":"screen_pixels","note":"visible crop can contain unrelated content; not isolated window pixels"}),
    )
}

pub(super) fn diagnostics() -> Value {
    match X::new() {
        Ok(x) => {
            let xtest = x
                .connection
                .query_extension(b"XTEST")
                .ok()
                .and_then(|r| r.reply().ok())
                .is_some_and(|r| r.present);
            json!({"connected":true,"xtest_available":xtest,"event_permission":"not_probed","capture_permission":"not_probed"})
        }
        Err(e) => {
            json!({"connected":false,"code":e.code,"event_permission":"unknown","capture_permission":"unknown"})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "enables Caps Lock and Num Lock only on the disposable Xvfb owned by linux-live.sh"]
    fn lock_keys_enable_for_owned_workflow() {
        assert_eq!(std::env::var("EV_COMPUTER_OWNED_X11").as_deref(), Ok("1"));
        let x = X::new().unwrap();
        for symbol in [0xffe5, 0xff7f] {
            let mask = x.modifier_mask(symbol).unwrap();
            assert_ne!(mask, 0);
            let before = u16::from(
                x.connection
                    .query_pointer(x.root)
                    .unwrap()
                    .reply()
                    .unwrap()
                    .mask,
            );
            if before & mask == 0 {
                let (code, _) = x.key(symbol).unwrap();
                x.event(2, code, 0, 0).unwrap();
                x.event(3, code, 0, 0).unwrap();
            }
        }
        let request =
            Request::parse(&json!({"action":"physical_click","space":"screen","x":1,"y":1}))
                .unwrap();
        assert!(prepare(&request, None).is_ok());
        let request = Request::parse(&json!({"action":"physical_type","text":"aA!"})).unwrap();
        assert!(prepare(&request, None).is_ok());
        eprintln!("owned Xvfb Caps Lock + Num Lock enabled; pointer and text plans accepted");
    }

    // split_mask is pure, so these run wherever the linux module compiles;
    // on non-Linux hosts they are compile-checked only, via
    // `cargo check --target x86_64-unknown-linux-gnu -p ev-computer --tests`.
    #[test]
    fn mask_scan_maps_button_bits_eight_to_fifteen_to_buttons_one_to_eight() {
        // horizontal scroll: ev posts X buttons 6/7, so a mid-scroll death
        // must leave a releasable control, not an invisible strand.
        let (buttons, unmatched) = split_mask(1 << 13, 0, 0);
        assert_eq!(buttons, vec![6]);
        assert!(unmatched.is_empty());
        let (buttons, unmatched) = split_mask((1 << 8) | (1 << 15), 0, 0);
        assert_eq!(buttons, vec![1, 8]);
        assert!(unmatched.is_empty());
    }

    #[test]
    fn mask_scan_reports_residual_bits_no_control_accounts_for() {
        // a latched non-lock modifier bit with no pressed key behind it.
        let (buttons, unmatched) = split_mask(1, 0, 0);
        assert!(buttons.is_empty());
        assert_eq!(unmatched, vec![0]);
        // a pressed modifier row accounts its own mask bit, and lock masks
        // stay excluded the way prepare excludes them.
        let (buttons, unmatched) = split_mask(1 | (1 << 9), 0, 1);
        assert_eq!(buttons, vec![2]);
        assert!(unmatched.is_empty());
        let (buttons, unmatched) = split_mask(1 << 1, 1 << 1, 0);
        assert!(buttons.is_empty());
        assert!(unmatched.is_empty());
    }
}
