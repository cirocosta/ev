//! AT-SPI runs in an owned worker so stalled D-Bus setup/send can be terminated.
mod atspi;
mod x11;
use super::{Backend, Context, Failure, Node, Request, Result, transport::Pipe};
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
pub(super) struct Linux {
    pipe: Pipe,
    unread: Vec<u32>,
}
impl Linux {
    pub fn new() -> Self {
        Self {
            pipe: Pipe::default(),
            unread: Vec::new(),
        }
    }
    #[allow(clippy::needless_pass_by_value)] // each adapter call owns a short-lived JSON request.
    fn call(&mut self, op: &str, data: Value, cx: &Context<'_>, mutation: bool) -> Result<Value> {
        let path = std::env::var_os("EV_COMPUTER_HELPER")
            .map_or_else(std::env::current_exe, |p| Ok(p.into()))
            .map_err(|_| Failure::new("INTERNAL", "locate ev computer worker"))?;
        self.pipe
            .call(&path, &["__computer-helper"], op, &data, cx, mutation)
    }
    fn node(value: Value) -> Result<Node> {
        serde_json::from_value(value).map_err(|_| Failure::new("INTERNAL", "invalid AT-SPI node"))
    }
    fn listing(&mut self, data: Value) -> Result<Vec<Node>> {
        #[derive(serde::Deserialize)]
        struct Listing {
            windows: Vec<Node>,
            unread: Vec<u32>,
        }
        // older helpers returned a bare window array with no completeness data.
        let invalid = || Failure::new("INTERNAL", "invalid AT-SPI windows");
        if !data.is_object() {
            return Err(invalid());
        }
        let listing: Listing = serde_json::from_value(data).map_err(|_| invalid())?;
        self.unread = listing.unread;
        Ok(listing.windows)
    }
}
#[test]
fn malformed_window_replies_leave_the_last_listing_intact() {
    let mut linux = Linux::new();
    linux
        .listing(json!({"windows": [], "unread": [79]}))
        .unwrap();
    for malformed in [
        json!([]),
        json!([[], []]),
        json!({}),
        json!({"windows": false, "unread": []}),
    ] {
        let error = linux.listing(malformed).expect_err("invalid worker reply");
        assert_eq!(error.code, "INTERNAL");
        assert_eq!(linux.unread(), &[79]);
    }
}
impl Backend for Linux {
    fn diagnostics(&mut self, cx: &Context<'_>) -> Result<Value> {
        self.call("diagnostics", json!({}), cx, false)
    }
    fn windows(&mut self, cx: &Context<'_>) -> Result<Vec<Node>> {
        let data = self.call("windows", json!({}), cx, false)?;
        self.listing(data)
    }
    fn unread(&self) -> &[u32] {
        &self.unread
    }
    fn read(&mut self, node: &Node, window: &Node, cx: &Context<'_>) -> Result<Node> {
        Self::node(self.call("read", json!({"id":node.id,"window":window.id}), cx, false)?)
    }
    fn child(&mut self, node: &Node, index: usize, cx: &Context<'_>) -> Result<Node> {
        Self::node(self.call("child", json!({"id":node.id,"index":index}), cx, false)?)
    }
    fn act(&mut self, request: &Request, target: Option<&Node>, cx: &Context<'_>) -> Result<Value> {
        if request.action() == "launch" {
            let info = self.call(
                "launch_info",
                json!({"app":request.string("app")}),
                cx,
                false,
            )?;
            let path = info["desktop_entry"]
                .as_str()
                .ok_or_else(|| Failure::new("INTERNAL", "missing desktop entry"))?;
            let mut command = std::process::Command::new("gio");
            command.arg("launch").arg(path);
            let mut result = super::launcher::run(command, cx)?;
            result["mechanism"] = "GIO desktop entry".into();
            result["app"] = request.string("app").into();
            return Ok(result);
        }
        let mut data = Value::Object(request.fields.clone());
        data["id"] = target.map_or(Value::Null, |n| n.id.clone().into());
        if request.action() == "press" || request.action().starts_with("physical_") {
            // request validation is platform-blind; cross-window drops are macOS-only.
            if request.action() == "physical_drag" && request.fields.contains_key("unverified_drop")
            {
                return Err(Failure::invalid(
                    "unverified_drop is macOS-only; Linux guarded drag rejects cross-window drops",
                ));
            }
            let planned = self.call("prepare_input", data, cx, false)?;
            let events: Vec<(u8, u8, i16, i16)> = serde_json::from_value(planned)
                .map_err(|_| Failure::new("INTERNAL", "invalid XTEST event plan"))?;
            let events = events
                .into_iter()
                .map(|(kind, detail, x, y)| crate::Input {
                    kind: match kind {
                        2 => "key_down",
                        3 => "key_up",
                        4 => "down",
                        5 => "up",
                        _ => "move",
                    }
                    .into(),
                    key: u16::from(detail),
                    button: u32::from(detail),
                    point: crate::Point {
                        x: f64::from(x),
                        y: f64::from(y),
                    },
                    ..Default::default()
                })
                .collect();
            let mut button_down = false;
            let mut result = super::sequence::deliver(events, cx, |input, cleanup, cx| {
                // mid-gesture waypoints stay id-less so only the guarded down and the
                // final up pay for the AT-SPI correlation and containment checks.
                let waypoint = button_down && matches!(input.kind.as_str(), "move" | "drag");
                self.call(
                    if cleanup {
                        "release_event"
                    } else {
                        "input_event"
                    },
                    json!({"input":input,"id":if cleanup || waypoint {None}else{target.map(|n|&n.id)},"bounds":target.map(|n|n.bounds)}),
                    cx,
                    true,
                )?;
                match input.kind.as_str() {
                    "down" => button_down = true,
                    "up" => button_down = false,
                    _ => {}
                }
                Ok(())
            })?;
            result["mechanism"] = "X11 XTEST".into();
            result["pointer_moved"] = matches!(
                request.action(),
                "physical_click" | "physical_scroll" | "physical_drag"
            )
            .into();
            return Ok(result);
        }
        self.call("act", data, cx, true)
    }
    fn retain(&mut self, ids: &[String], cx: &Context<'_>) -> Result<()> {
        self.call("retain", json!({"ids":ids}), cx, false)?;
        Ok(())
    }
    fn release_input(&mut self, cx: &Context<'_>) -> Result<Value> {
        super::recovery::recover(
            cx,
            |op, data, mutation| self.call(op, data, cx, mutation),
            super::recovery::linux_probe,
        )
    }
    fn screenshot(&mut self, window: Option<&Node>, cx: &Context<'_>) -> Result<(Value, Vec<u8>)> {
        // X11 capture is transported as a private PNG path, never base64 in a model response.
        let dir =
            crate::private_tempdir().map_err(|_| Failure::new("INTERNAL", "capture directory"))?;
        let path = dir.path().join("capture.png");
        let mut result = self.call(
            "capture",
            json!({"id":window.map(|w| &w.id),"path":path}),
            cx,
            false,
        )?;
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .map_err(|_| Failure::new("ACTION_FAILED", "capture file unavailable"))?
            .take((16 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::new("ACTION_FAILED", "read capture file"))?;
        result["timestamp_unix_ms"] = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .to_string()
            .into();
        Ok((result, bytes))
    }
}
/// Private executable entry. Only an owned worker uses stdin/stdout; no model runs here.
pub fn worker() -> std::io::Result<()> {
    let mut adapter: Option<atspi::Atspi> = None;
    let input = std::io::stdin();
    let mut input = input.lock();
    let mut output = std::io::stdout().lock();
    loop {
        let mut bytes = Vec::new();
        let n = (&mut input)
            .take(256 * 1024 + 1)
            .read_until(b'\n', &mut bytes)?;
        if n == 0 {
            return Ok(());
        }
        if n > 256 * 1024 || bytes.last() != Some(&b'\n') {
            return Err(std::io::Error::other("native request exceeds limit"));
        }
        let response = (|| -> Result<Value> {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| Failure::invalid("invalid worker request"))?;
            let op = value["op"].as_str().unwrap_or("");
            let data = &value["data"];
            if op == "diagnostics" {
                let bus_error = if adapter.is_none() {
                    match atspi::Atspi::new() {
                        Ok(bus) => {
                            adapter = Some(bus);
                            None
                        }
                        Err(e) => Some(e.code),
                    }
                } else {
                    None
                };
                return Ok(
                    json!({"platform":"linux","session_type":std::env::var("XDG_SESSION_TYPE").unwrap_or_default(),"accessibility_bus_connected":adapter.is_some(),"accessibility_error":bus_error,"x11":x11::diagnostics(),"semantic":"AT-SPI","physical":"X11 XTEST when available; Wayland unsupported","capture":"X11 visible crop; Wayland portal unsupported","dbus_wire_limit_bytes":128*1024*1024,"dbus_decode_limit_bytes":64*1024}),
                );
            }
            if op == "launch_info" {
                return atspi::launch_info(data["app"].as_str().unwrap_or(""));
            }
            if op == "held" {
                return x11::held();
            }
            if op == "input_event" && data["id"].is_string() {
                if adapter.is_none() {
                    return Err(Failure::new("STALE_REF", "input worker restarted"));
                }
                return adapter
                    .as_mut()
                    .ok_or_else(|| Failure::new("STALE_REF", "input worker restarted"))?
                    .handle(op, data);
            }
            if matches!(op, "input_event" | "release_event") {
                let input: crate::Input = serde_json::from_value(data["input"].clone())
                    .map_err(|_| Failure::invalid("invalid native input"))?;
                return x11::post(&input, None);
            }
            if data["id"].is_null() || data["id"].as_str() == Some("") {
                if op == "capture" {
                    return x11::capture(
                        None,
                        data["path"]
                            .as_str()
                            .ok_or_else(|| Failure::invalid("capture path"))?,
                    );
                }
                if op == "prepare_input" {
                    let mut fields = data
                        .as_object()
                        .ok_or_else(|| Failure::invalid("input request"))?
                        .clone();
                    fields.remove("id");
                    return x11::prepare(&Request::parse(&Value::Object(fields))?, None);
                }
            }
            if adapter.is_none() {
                adapter = Some(atspi::Atspi::new()?);
            }
            adapter
                .as_mut()
                .ok_or_else(|| Failure::new("INTERNAL", "AT-SPI adapter unavailable"))?
                .handle(op, data)
        })();
        let mut reply = match response { Ok(data) => json!({"data":data}), Err(error) => json!({"error":{"code":error.code,"message":error.message,"dispatched":error.delivery != "not_delivered","reset":error.reset}}) }.to_string();
        if reply.len() > 256 * 1024 {
            reply = json!({"error":{"code":"LIMIT_EXCEEDED","message":"worker reply exceeds 64 KiB","dispatched":false}}).to_string();
        }
        reply.push('\n');
        output.write_all(reply.as_bytes())?;
        output.flush()?;
    }
}
