//! One bounded, session-owned AX helper. Killing it invalidates all native handles.
use super::{Backend, Context, Failure, Node, Request, Result, transport::Pipe};
use serde_json::{Value, json};
use std::{
    io::Read,
    process::Command,
    sync::{Mutex, OnceLock},
};
struct Binary {
    _directory: tempfile::TempDir,
    path: std::path::PathBuf,
}
static BINARY: OnceLock<Binary> = OnceLock::new();
static BUILD: Mutex<()> = Mutex::new(());
pub(super) struct Mac {
    pipe: Pipe,
}
impl Mac {
    pub fn new() -> Self {
        Self {
            pipe: Pipe::default(),
        }
    }
    #[allow(clippy::needless_pass_by_value)] // each adapter call owns its short-lived JSON request.
    fn call(&mut self, op: &str, data: Value, cx: &Context<'_>, mutation: bool) -> Result<Value> {
        let build_guard = loop {
            cx.check()?;
            match BUILD.try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::WouldBlock) => cx.pause()?,
                Err(_) => return Err(Failure::new("INTERNAL", "AX helper compiler lock poisoned")),
            }
        };
        if BINARY.get().is_none() {
            let directory = crate::private_tempdir()
                .map_err(|_| Failure::new("INTERNAL", "create private helper directory"))?;
            let source = directory.path().join("main.swift");
            let path = directory.path().join("ax-helper");
            std::fs::write(
                &source,
                format!(
                    "{}\n{}",
                    include_str!("../../assets/computer.swift"),
                    include_str!("../../assets/accessibility.swift")
                ),
            )
            .map_err(|_| Failure::new("INTERNAL", "write AX helper source"))?;
            let mut command = Command::new("/usr/bin/xcrun");
            command
                .args(["swiftc", "-O", "-D", "COMPUTER_FOCUS_TESTS"])
                .arg(source)
                .arg("-o")
                .arg(&path);
            crate::native::run_post(command, cx.cancelled, cx.deadline).map_err(|e| {
                cx.check()
                    .err()
                    .unwrap_or_else(|| Failure::new("INTERNAL", format!("compile AX helper: {e}")))
            })?;
            let _ = BINARY.set(Binary {
                _directory: directory,
                path,
            });
        }
        drop(build_guard);
        let path = &BINARY
            .get()
            .ok_or_else(|| Failure::new("INTERNAL", "AX helper unavailable"))?
            .path;
        self.pipe.call(path, &[], op, &data, cx, mutation)
    }
    #[allow(clippy::too_many_lines)] // keep the complete physical event plan together.
    fn physical(
        &mut self,
        request: &Request,
        target: Option<&Node>,
        cx: &Context<'_>,
    ) -> Result<Value> {
        let mut data = Value::Object(request.fields.clone());
        data["id"] = target.map_or(Value::Null, |n| n.id.clone().into());
        // the helper guard resolves native identities, not public window handles.
        data["window"] = data["id"].clone();
        let point = self.call("prepare_input", data, cx, false)?;
        let point = crate::Point {
            x: point["x"].as_f64().unwrap_or(0.0),
            y: point["y"].as_f64().unwrap_or(0.0),
        };
        let action = request.action();
        let events = if action == "press" {
            crate::input::key_inputs(&request.chord())
                .map_err(|_| Failure::invalid("unsupported key chord"))?
        } else if action == "physical_type" {
            crate::input::text_inputs(request.string("text"))
        } else if action == "physical_drag" {
            // the helper verified the anchor; waypoints convert window->screen from
            // the same bounds the guard compares at the guarded down and drop.
            let bounds = target
                .map(|n| n.bounds)
                .ok_or_else(|| Failure::invalid("physical_drag requires a window"))?;
            let at = |waypoint: crate::Point| crate::Point {
                x: bounds.x + waypoint.x,
                y: bounds.y + waypoint.y,
            };
            let points = request.points()?;
            let event = |kind: &str, point: crate::Point| crate::Input {
                kind: kind.into(),
                point,
                count: 1,
                ..Default::default()
            };
            let mut events = vec![event("move", point)];
            events.push(event("down", point));
            for waypoint in &points[1..] {
                events.push(event("drag", at(*waypoint)));
            }
            let last = points[points.len() - 1];
            events.push(event("up", at(last)));
            events
        } else {
            let event = |kind: &str| crate::Input {
                kind: kind.into(),
                point,
                ..Default::default()
            };
            let mut events = vec![event("move")];
            if action == "physical_click" {
                for count in 1..=request.number("count", 1) {
                    for kind in ["down", "up"] {
                        events.push(crate::Input {
                            button: u32::from(request.string("button") == "right"),
                            count: u32::try_from(count).unwrap_or(1),
                            ..event(kind)
                        });
                    }
                }
            } else {
                let amount = if matches!(request.string("direction"), "up" | "left") {
                    80
                } else {
                    -80
                };
                for _ in 0..request.number("steps", 1) {
                    events.push(crate::Input {
                        dx: if matches!(request.string("direction"), "left" | "right") {
                            amount
                        } else {
                            0
                        },
                        dy: if matches!(request.string("direction"), "up" | "down") {
                            amount
                        } else {
                            0
                        },
                        ..event("scroll")
                    });
                }
            }
            events
        };
        // validation admits the field on physical_drag alone.
        let unverified_drop = request.fields.get("unverified_drop") == Some(&Value::Bool(true));
        let mut button_down = false;
        let mut result = super::sequence::deliver(events, cx, |input, cleanup, cx| {
            self.call(
                if cleanup {
                    "release_event"
                } else {
                    "input_event"
                },
                payload(input, target, cleanup, button_down, unverified_drop),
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
        result["mechanism"] = "CGEvent".into();
        result["pointer_moved"] = (action == "physical_click"
            || action == "physical_scroll"
            || action == "physical_drag")
            .into();
        if unverified_drop {
            // nothing checked that the release belonged to the window.
            result["unverified_drop"] = true.into();
        }
        Ok(result)
    }
    fn node(value: Value) -> Result<Node> {
        serde_json::from_value(value).map_err(|_| Failure::new("INTERNAL", "invalid AX node"))
    }
}
/// one helper event. the helper verifies the receiver and the window geometry
/// only for an event that carries the target id.
fn payload(
    input: &crate::Input,
    target: Option<&Node>,
    cleanup: bool,
    held: bool,
    unverified_drop: bool,
) -> Value {
    // mid-gesture waypoints stay id-less so only the guarded down and the
    // final up pay for receiver/geometry verification. unverified_drop is
    // consent to release outside the verified window, so that up goes
    // id-less too; the down keeps its guard.
    let unguarded = cleanup
        || held
            && match input.kind.as_str() {
                "move" | "drag" => true,
                "up" => unverified_drop,
                _ => false,
            };
    json!({"id":if unguarded {None} else {target.map(|n| &n.id)},"input":input,"bounds":target.map(|n| n.bounds)})
}
impl Backend for Mac {
    fn diagnostics(&mut self, cx: &Context<'_>) -> Result<Value> {
        self.call("diagnostics", json!({}), cx, false)
    }
    fn windows(&mut self, cx: &Context<'_>) -> Result<Vec<Node>> {
        serde_json::from_value(self.call("windows", json!({}), cx, false)?)
            .map_err(|_| Failure::new("INTERNAL", "invalid AX windows"))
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
            let mut command = Command::new("/usr/bin/open");
            command.arg("-b").arg(request.string("app"));
            let mut result = super::launcher::run(command, cx)?;
            result["mechanism"] = "LaunchServices".into();
            result["app"] = info;
            return Ok(result);
        }
        if request.action() == "press" || request.action().starts_with("physical_") {
            return self.physical(request, target, cx);
        }
        let mut data = Value::Object(request.fields.clone());
        data["id"] = target.map_or(Value::Null, |n| n.id.clone().into());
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
            super::recovery::macos_probe,
        )
    }
    fn screenshot(&mut self, window: Option<&Node>, cx: &Context<'_>) -> Result<(Value, Vec<u8>)> {
        let metadata = self.call(
            "capture_info",
            json!({"id":window.map(|w| &w.id)}),
            cx,
            false,
        )?;
        let directory =
            crate::private_tempdir().map_err(|_| Failure::new("INTERNAL", "capture directory"))?;
        let path = directory.path().join("capture.png");
        let mut command = Command::new("/usr/sbin/screencapture");
        command.args(["-x", "-o", "-a", "-t", "png"]);
        if let Some(id) = metadata["cg_id"].as_u64() {
            command.arg("-l").arg(id.to_string());
        } else {
            command.arg("-m");
        }
        command.arg(&path);
        crate::native::run_post(command, cx.cancelled, cx.deadline).map_err(|_| {
            cx.check()
                .err()
                .unwrap_or_else(|| Failure::new("ACTION_FAILED", "native capture failed"))
        })?;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|_| Failure::new("ACTION_FAILED", "capture file missing"))?
            .take((16 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::new("ACTION_FAILED", "read capture"))?;
        if let Some(window) = window {
            self.call("capture_info", json!({"id":window.id}), cx, false)
                .and_then(|after| {
                    if after == metadata {
                        Ok(after)
                    } else {
                        Err(Failure::new(
                            "STALE_REF",
                            "window geometry changed during capture",
                        ))
                    }
                })?;
        }
        Ok((metadata, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the id that each event of a two-waypoint drag carries to the helper.
    fn ids(unverified_drop: bool) -> Vec<Value> {
        let window = Node {
            id: "w".into(),
            ..Default::default()
        };
        [
            ("move", false),
            ("down", false),
            ("drag", true),
            ("drag", true),
            ("up", true),
        ]
        .into_iter()
        .map(|(kind, held)| {
            let input = crate::Input {
                kind: kind.into(),
                ..Default::default()
            };
            payload(&input, Some(&window), false, held, unverified_drop)["id"].clone()
        })
        .collect()
    }

    #[test]
    fn a_drag_guards_its_down_and_its_drop_but_not_its_waypoints() {
        let id = Value::from("w");
        assert_eq!(
            ids(false),
            [id.clone(), id.clone(), Value::Null, Value::Null, id]
        );
    }

    #[test]
    fn unverified_drop_releases_without_the_window_guard() {
        let id = Value::from("w");
        // consent covers the release alone: the drag still starts guarded.
        assert_eq!(
            ids(true),
            [id.clone(), id, Value::Null, Value::Null, Value::Null]
        );
    }
}
