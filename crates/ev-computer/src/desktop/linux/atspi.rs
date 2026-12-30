//! Indexed AT-SPI tree access and native semantic operations; no input fallback.
use super::super::{Failure, Node, Request, Result};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use zbus::{
    blocking::{Connection, Proxy, connection::Builder},
    zvariant::{OwnedObjectPath, OwnedValue, Type},
};
type Object = (String, OwnedObjectPath);
/// The path of the reference that stands for no object.
const NULL: &str = "/org/a11y/atspi/null";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
#[derive(Clone, PartialEq)]
struct Identity {
    owner: String,
    path: String,
    pid: u32,
    birth: String,
    role: String,
    accessible_id: String,
    parent: Object,
    window: Object,
}
pub(super) struct Atspi {
    bus: Connection,
    refs: HashMap<String, Identity>,
}
fn error(_: impl std::fmt::Display) -> Failure {
    Failure::new("ACTION_FAILED", "native AT-SPI call failed or timed out")
}
fn bus_error(error: zbus::Error) -> Failure {
    let (code, reset) = match error {
        zbus::Error::InputOutput(e) => (
            if e.kind() == std::io::ErrorKind::TimedOut {
                "TIMEOUT"
            } else {
                "ACTION_FAILED"
            },
            true,
        ),
        zbus::Error::Connection(..) | zbus::Error::Handshake(..) => ("NO_DESKTOP", true),
        zbus::Error::MethodError(name, _, _) => match name.as_str() {
            "org.freedesktop.DBus.Error.NoReply" | "org.freedesktop.DBus.Error.Timeout" => {
                ("TIMEOUT", true)
            }
            "org.freedesktop.DBus.Error.Disconnected" => ("NO_DESKTOP", true),
            "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownInterface" => ("UNSUPPORTED", false),
            "org.freedesktop.DBus.Error.AccessDenied" => ("PERMISSION_DENIED", false),
            "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownObject" => ("STALE_REF", false),
            _ => ("ACTION_FAILED", false),
        },
        _ => ("ACTION_FAILED", false),
    };
    Failure {
        code,
        message:
            "native accessibility request failed; transport replies may arrive after a timeout"
                .into(),
        delivery: "not_delivered",
        reset,
        details: None,
        posts: None,
    }
}
impl Atspi {
    pub fn new() -> Result<Self> {
        let session = Builder::session()
            .map_err(|_| {
                Failure::new(
                    "NO_DESKTOP",
                    "no session bus; run in a graphical login session",
                )
            })?
            .method_timeout(Duration::from_millis(300))
            .build()
            .map_err(error)?;
        let proxy =
            Proxy::new(&session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus").map_err(error)?;
        let reply = proxy.call_method("GetAddress", &()).map_err(|_| {
            Failure::new(
                "NO_DESKTOP",
                "accessibility bus unavailable; enable toolkit accessibility",
            )
        })?;
        if reply.data().len() > 64 * 1024 {
            return Err(Failure::new(
                "LIMIT_EXCEEDED",
                "accessibility bus address exceeds limit",
            ));
        }
        let address: String = reply.body().deserialize().map_err(error)?;
        let bus = Builder::address(address.as_str())
            .map_err(error)?
            .method_timeout(Duration::from_millis(300))
            .build()
            .map_err(error)?;
        Ok(Self {
            bus,
            refs: HashMap::new(),
        })
    }
    fn call<B: Serialize + Type, T: DeserializeOwned + Type>(
        &self,
        object: &Object,
        interface: &str,
        method: &str,
        body: &B,
    ) -> Result<T> {
        let proxy = Proxy::new(&self.bus, object.0.as_str(), object.1.as_str(), interface)
            .map_err(error)?;
        let reply = proxy.call_method(method, body).map_err(bus_error)?;
        if reply.data().len() > 64 * 1024 {
            return Err(Failure::new(
                "LIMIT_EXCEEDED",
                "AT-SPI reply exceeds decode budget",
            ));
        }
        reply.body().deserialize().map_err(error)
    }
    fn property(&self, object: &Object, interface: &str, name: &str) -> Result<OwnedValue> {
        self.call(
            object,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(interface, name),
        )
    }
    fn string(
        &self,
        object: &Object,
        interface: &str,
        name: &str,
        cap: usize,
        overflow: &'static str,
    ) -> Result<String> {
        let value = String::try_from(self.property(object, interface, name)?).map_err(error)?;
        if value.len() > cap {
            return Err(Failure::new(overflow, "AT-SPI property exceeds byte limit"));
        }
        Ok(value)
    }
    fn count(&self, object: &Object) -> Result<usize> {
        let n = i32::try_from(self.property(object, ACCESSIBLE, "ChildCount")?).map_err(error)?;
        usize::try_from(n).map_err(error)
    }
    fn object(identity: &Identity) -> Result<Object> {
        Ok((
            identity.owner.clone(),
            OwnedObjectPath::try_from(identity.path.clone()).map_err(error)?,
        ))
    }
    fn owner(&self, object: &Object) -> Result<Object> {
        let bus = (
            "org.freedesktop.DBus".into(),
            OwnedObjectPath::try_from("/org/freedesktop/DBus").map_err(error)?,
        );
        let owner: String = self.call(
            &bus,
            "org.freedesktop.DBus",
            "GetNameOwner",
            &(object.0.as_str(),),
        )?;
        Ok((owner, object.1.clone()))
    }
    /// The process behind an object, which the bus knows even if it is busy.
    fn pid(&self, object: &Object) -> Result<u32> {
        let bus = (
            "org.freedesktop.DBus".into(),
            OwnedObjectPath::try_from("/org/freedesktop/DBus").map_err(error)?,
        );
        self.call(
            &bus,
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            &(object.0.as_str(),),
        )
    }
    fn identity(&self, object: &Object, window: &Object) -> Result<Identity> {
        let object = self.owner(object)?;
        let pid = self.pid(&object)?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).map_err(error)?;
        let birth = stat
            .rsplit_once(')')
            .and_then(|(_, s)| s.split_whitespace().nth(19))
            .ok_or_else(|| Failure::new("STALE_REF", "process birth identity unavailable"))?
            .to_owned();
        let role: String = self.call(&object, ACCESSIBLE, "GetRoleName", &())?;
        let accessible_id =
            match self.string(&object, ACCESSIBLE, "AccessibleId", 512, "LIMIT_EXCEEDED") {
                Ok(value) => value,
                Err(e) if e.reset => return Err(e),
                Err(_) => String::new(),
            };
        let parent = self
            .property(&object, ACCESSIBLE, "Parent")
            .and_then(|v| <Object>::try_from(v).map_err(error))?;
        Ok(Identity {
            owner: object.0,
            path: object.1.to_string(),
            pid,
            birth,
            role,
            accessible_id,
            parent,
            window: window.clone(),
        })
    }
    fn remember(&mut self, object: &Object, window: &Object) -> Result<String> {
        let identity = self.identity(object, window)?;
        if let Some((id, _)) = self.refs.iter().find(|(_, old)| **old == identity) {
            return Ok(id.clone());
        }
        if self.refs.len() >= 6000 {
            return Err(Failure::new("LIMIT_EXCEEDED", "AT-SPI object store full"));
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.refs.insert(id.clone(), identity);
        Ok(id)
    }
    fn resolve(&self, id: &str) -> Result<Identity> {
        let old = self
            .refs
            .get(id)
            .ok_or_else(|| Failure::new("STALE_REF", "native ref expired"))?;
        let current = self
            .identity(&Self::object(old)?, &old.window)
            .map_err(|mut e| {
                if !matches!(e.code, "TIMEOUT" | "CANCELLED" | "PERMISSION_DENIED") {
                    e.code = "STALE_REF";
                }
                e.message = "native identity no longer verifiable".into();
                e
            })?;
        if current != *old {
            return Err(Failure::new("STALE_REF", "native identity changed"));
        }
        let mut object = Self::object(old)?;
        for _ in 0..64 {
            if object == old.window {
                return Ok(old.clone());
            }
            object = self
                .property(&object, ACCESSIBLE, "Parent")
                .and_then(|v| <Object>::try_from(v).map_err(error))?;
            if object.1.as_str().ends_with("/null") {
                break;
            }
        }
        Err(Failure::new(
            "STALE_REF",
            "element window membership changed",
        ))
    }
    fn interfaces(&self, object: &Object) -> Result<Vec<String>> {
        self.call(object, ACCESSIBLE, "GetInterfaces", &())
    }
    fn node(&self, id: &str) -> Result<Node> {
        self.observe_node(id, false)
    }
    #[allow(clippy::too_many_lines)] // one bounded native observation, without hidden follow-up dispatch.
    fn observe_node(&self, id: &str, listing: bool) -> Result<Node> {
        let identity = self.resolve(id)?;
        let object = Self::object(&identity)?;
        let words: Vec<u32> = self.call(&object, ACCESSIBLE, "GetState", &())?;
        if words.len() < 2 {
            return Err(Failure::new("ACTION_FAILED", "incomplete AT-SPI states"));
        }
        let bit = |n: usize| words.get(n / 32).is_some_and(|w| w & (1 << (n % 32)) != 0);
        if bit(6) || bit(27) {
            return Err(Failure::new("STALE_REF", "AT-SPI object defunct or stale"));
        }
        let mut states = HashMap::new();
        states.insert("enabled".into(), bit(8));
        for (name, applicable, value) in [
            ("focused", 11, 12),
            ("selected", 22, 23),
            ("expanded", 9, 10),
        ] {
            if bit(applicable) || bit(value) {
                states.insert(name.into(), bit(value));
            }
        }
        states.insert("visible".into(), bit(25) && bit(30));
        if (bit(41)
            || ["check box", "radio button", "toggle button"].contains(&identity.role.as_str()))
            && !bit(32)
        {
            states.insert("checked".into(), bit(4));
        }
        let interfaces = self.interfaces(&object)?;
        let supports = |suffix: &str| interfaces.iter().any(|s| s.ends_with(suffix));
        let mut actions = Vec::new();
        if supports("Action") {
            let count =
                i32::try_from(self.property(&object, "org.a11y.atspi.Action", "NActions")?)
                    .map_err(error)?;
            if !(0..=64).contains(&count) {
                return Err(Failure::new(
                    "LIMIT_EXCEEDED",
                    "AT-SPI action count exceeds limit",
                ));
            }
            for index in 0..count {
                let name: String =
                    self.call(&object, "org.a11y.atspi.Action", "GetName", &(index,))?;
                if let Some(verb) = action_verb(&name)
                    && !actions.iter().any(|s| s == verb)
                {
                    actions.push(verb.to_owned());
                }
            }
        }
        if supports("Component") {
            if bit(11) {
                actions.push("focus_element".into());
            }
            actions.push("scroll_into_view".into());
        }
        if states.contains_key("checked") && actions.iter().any(|a| a == "click" || a == "toggle") {
            actions.push("check".into());
            if identity.role != "radio button" {
                actions.push("uncheck".into());
                if !actions.iter().any(|a| a == "toggle") {
                    actions.push("toggle".into());
                }
            }
        }
        if supports("EditableText") && !bit(43) {
            actions.extend(["type".into(), "set_value".into()]);
        }
        if supports("Value") && identity.role == "scroll bar" {
            actions.push("scroll".into());
        }
        let protected = identity.role == "password text";
        let value = if supports("Text") && !protected {
            let count =
                i32::try_from(self.property(&object, "org.a11y.atspi.Text", "CharacterCount")?)
                    .map_err(error)?;
            if count > 4096 {
                None
            } else {
                let text: String =
                    self.call(&object, "org.a11y.atspi.Text", "GetText", &(0_i32, count))?;
                if text.len() <= 4096 { Some(text) } else { None }
            }
        } else {
            None
        };
        if protected {
            actions.retain(|a| a != "type" && a != "set_value");
        }
        let bounds = if supports("Component") {
            match self.call::<_, (i32, i32, i32, i32)>(
                &object,
                "org.a11y.atspi.Component",
                "GetExtents",
                &(0_u32,),
            ) {
                Ok((x, y, w, h)) => crate::Rect {
                    x: f64::from(x),
                    y: f64::from(y),
                    width: f64::from(w),
                    height: f64::from(h),
                },
                Err(e)
                    if listing && (e.reset || matches!(e.code, "STALE_REF" | "LIMIT_EXCEEDED")) =>
                {
                    return Err(e);
                }
                Err(_) => crate::Rect::default(),
            }
        } else {
            crate::Rect::default()
        };
        // a long label makes one window unreadable during discovery. direct
        // reads must still report the limit so a wait can retry.
        let overflow = if listing {
            "ACTION_FAILED"
        } else {
            "LIMIT_EXCEEDED"
        };
        let name = self.string(&object, ACCESSIBLE, "Name", 512, overflow)?;
        let app = if object == identity.window {
            let app: Object = self.call(&object, ACCESSIBLE, "GetApplication", &())?;
            self.string(&app, ACCESSIBLE, "Name", 512, overflow)?
        } else {
            String::new()
        };
        Ok(Node {
            id: id.into(),
            role: match identity.role.as_str() {
                "push button" => "button".into(),
                "frame" | "dialog" => "window".into(),
                "filler" => "group".into(),
                "scroll pane" => "scroll_area".into(),
                role => role.replace(' ', "_"),
            },
            title: if object == identity.window {
                name.clone()
            } else {
                String::new()
            },
            name,
            value,
            states,
            actions,
            children: self.count(&object)?,
            app,
            bounds,
            name_truncated: false,
            title_truncated: false,
            pid: None,
            app_path: None,
        })
    }
    fn windows(&mut self) -> Result<Value> {
        let registry = (
            "org.a11y.atspi.Registry".into(),
            OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root").map_err(error)?,
        );
        let count = self.count(&registry)?;
        if count > 256 {
            return Err(Failure::new("LIMIT_EXCEEDED", "too many accessible apps"));
        }
        let mut windows = Vec::new();
        let mut unread = Vec::new();
        for index in 0..count {
            let app: Object = self.call(
                &registry,
                ACCESSIBLE,
                "GetChildAtIndex",
                &(i32::try_from(index).map_err(error)?,),
            )?;
            let count = match self.count(&app) {
                Ok(count) => count,
                Err(e) => {
                    self.skip_failure(&app, e, &mut unread)?;
                    continue;
                }
            };
            if count > 256 {
                return Err(Failure::new("LIMIT_EXCEEDED", "too many app windows"));
            }
            for index in 0..count {
                if windows.len() >= 256 {
                    return Err(Failure::new("LIMIT_EXCEEDED", "too many windows"));
                }
                match self.window(&app, index) {
                    Ok(Some(node)) => windows.push(node),
                    Ok(None) if count == 1 => {}
                    // closing one of several windows may have moved another
                    // window into a slot we already visited.
                    Ok(None) => self.mark_unread(&app, &mut unread)?,
                    Err(e) => {
                        let busy = e.code == "TIMEOUT";
                        self.skip_failure(&app, e, &mut unread)?;
                        if busy {
                            break;
                        }
                    }
                }
            }
        }
        Ok(json!({"windows":windows,"unread":unread}))
    }
    fn window(&mut self, app: &Object, index: usize) -> Result<Option<Node>> {
        let index = i32::try_from(index).map_err(error)?;
        let object: Object = self.call(app, ACCESSIBLE, "GetChildAtIndex", &(index,))?;
        if object.1.as_str() == NULL {
            return Ok(None);
        }
        let object = self.owner(&object)?;
        let id = self.remember(&object, &object)?;
        let mut node = self.observe_node(&id, true)?;
        // the bus connection's pid, which X11 correlation also
        // requires to equal the client's _NET_WM_PID.
        node.pid = self.refs.get(&id).map(|identity| identity.pid);
        node.app_path = node.pid.and_then(executable);
        Ok(Some(node))
    }
    /// Go on without a window that `app` could not give. If the app has
    /// exited it has none. Otherwise its pid goes in `unread`, since this
    /// listing may lack windows that it has.
    fn skip_failure(&self, app: &Object, failure: Failure, unread: &mut Vec<u32>) -> Result<()> {
        if failure.code == "LIMIT_EXCEEDED" || failure.reset && failure.code != "TIMEOUT" {
            return Err(failure);
        }
        self.mark_unread(app, unread)
    }
    fn mark_unread(&self, app: &Object, unread: &mut Vec<u32>) -> Result<()> {
        match self.pid(app) {
            Ok(pid) if !unread.contains(&pid) => unread.push(pid),
            Err(e) if e.code != "STALE_REF" => return Err(e),
            _ => {}
        }
        Ok(())
    }
    fn semantic(&mut self, request: &Request, id: &str) -> Result<Value> {
        let identity = self.resolve(id)?;
        let object = Self::object(&identity)?;
        let action = request.action();
        let mut dispatched = false;
        let result = (|| -> Result<Value> {
            match action {
                "focus_element" | "focus_window" | "scroll_into_view" => {
                    dispatched = true;
                    let success: bool = if action == "scroll_into_view" {
                        self.call(&object, "org.a11y.atspi.Component", "ScrollTo", &(6_u32,))?
                    } else {
                        self.call(&object, "org.a11y.atspi.Component", "GrabFocus", &())?
                    };
                    if !success {
                        return Err(Failure::new(
                            "ACTION_FAILED",
                            "AT-SPI component request rejected",
                        ));
                    }
                }
                "type" | "set_value" => {
                    self.edit_text(&object, &identity, request, &mut dispatched)?;
                }
                "scroll" => return self.scroll(&object, &identity.role, request, &mut dispatched),
                _ => self.native_action(&object, &identity.role, action, &mut dispatched)?,
            }
            Ok(json!({"delivery":"delivered_unverified","retry_safe":false,"mechanism":"AT-SPI"}))
        })();
        result.map_err(|e| if dispatched { e.uncertain() } else { e })
    }
    fn edit_text(
        &self,
        object: &Object,
        identity: &Identity,
        request: &Request,
        dispatched: &mut bool,
    ) -> Result<()> {
        let action = request.action();

        if identity.role == "password text" {
            return Err(Failure::new("UNSUPPORTED", "protected text unavailable"));
        }
        let text = request.string("text");
        if action == "set_value" {
            *dispatched = true;
            let success: bool = self.call(
                object,
                "org.a11y.atspi.EditableText",
                "SetTextContents",
                &(text,),
            )?;
            if !success {
                return Err(Failure::new("ACTION_FAILED", "text replacement rejected"));
            }
        } else {
            let app: Object = self.call(object, ACCESSIBLE, "GetApplication", &())?;
            let toolkit = self
                .string(
                    &app,
                    "org.a11y.atspi.Application",
                    "ToolkitName",
                    128,
                    "LIMIT_EXCEEDED",
                )?
                .to_lowercase();
            let units = text_units(&toolkit, text)?;
            let count: i32 = self.call(object, "org.a11y.atspi.Text", "GetNSelections", &())?;
            if !(0..=1).contains(&count) {
                return Err(Failure::new(
                    "UNSUPPORTED",
                    "multiple text selections are unsupported",
                ));
            }
            let position = if count == 1 {
                let (start, end): (i32, i32) =
                    self.call(object, "org.a11y.atspi.Text", "GetSelection", &(0_i32,))?;
                if start < 0 || end < start {
                    return Err(Failure::new("UNSUPPORTED", "invalid native selection"));
                }
                *dispatched = true;
                let success: bool = self.call(
                    object,
                    "org.a11y.atspi.EditableText",
                    "DeleteText",
                    &(start, end),
                )?;
                if !success {
                    return Err(Failure::new("ACTION_FAILED", "selection deletion rejected"));
                }
                start
            } else {
                i32::try_from(self.property(object, "org.a11y.atspi.Text", "CaretOffset")?)
                    .map_err(error)?
            };
            *dispatched = true;
            let success: bool = self.call(
                object,
                "org.a11y.atspi.EditableText",
                "InsertText",
                &(position, text, units),
            )?;
            if !success {
                return Err(Failure::new(
                    "ACTION_FAILED",
                    "text insertion failed; selection deletion may have completed",
                ));
            }
        }
        Ok(())
    }
    fn scroll(
        &self,
        object: &Object,
        role: &str,
        request: &Request,
        dispatched: &mut bool,
    ) -> Result<Value> {
        if role != "scroll bar" {
            return Err(Failure::new(
                "UNSUPPORTED",
                "target an accessible scroll_bar or request physical_scroll explicitly",
            ));
        }
        let interface = "org.a11y.atspi.Value";
        let current =
            f64::try_from(self.property(object, interface, "CurrentValue")?).map_err(error)?;
        let minimum =
            f64::try_from(self.property(object, interface, "MinimumValue")?).map_err(error)?;
        let maximum =
            f64::try_from(self.property(object, interface, "MaximumValue")?).map_err(error)?;
        let step =
            f64::try_from(self.property(object, interface, "MinimumIncrement")?).map_err(error)?;
        if ![current, minimum, maximum, step]
            .iter()
            .all(|v| v.is_finite())
            || maximum < minimum
        {
            return Err(Failure::new("UNSUPPORTED", "invalid scrollbar range"));
        }
        let delta = if step > 0.0 {
            step
        } else {
            (maximum - minimum) / 10.0
        };
        let signed = if ["up", "left"].contains(&request.string("direction")) {
            -delta
        } else {
            delta
        };
        let new = (current
            + signed * f64::from(u32::try_from(request.number("steps", 1)).map_err(error)?))
        .clamp(minimum, maximum);
        *dispatched = true;
        self.call::<_, ()>(
            object,
            "org.freedesktop.DBus.Properties",
            "Set",
            &(interface, "CurrentValue", zbus::zvariant::Value::from(new)),
        )?;
        Ok(
            json!({"delivery":"delivered_unverified","retry_safe":false,"mechanism":"AT-SPI Value","steps_delivered":request.number("steps",1)}),
        )
    }
    fn native_action(
        &self,
        object: &Object,
        role: &str,
        action: &str,
        dispatched: &mut bool,
    ) -> Result<()> {
        if role == "radio button" && matches!(action, "uncheck" | "toggle") {
            return Err(Failure::new(
                "UNSUPPORTED",
                "radio-button click cannot reliably clear selection",
            ));
        }
        if action == "select" {
            let parent: Object = self
                .property(object, ACCESSIBLE, "Parent")
                .and_then(|v| Object::try_from(v).map_err(error))?;
            if self
                .interfaces(&parent)?
                .iter()
                .any(|i| i.ends_with(".Selection"))
            {
                let index: i32 = self.call(object, ACCESSIBLE, "GetIndexInParent", &())?;
                if index < 0 {
                    return Err(Failure::new("STALE_REF", "selection index unavailable"));
                }
                *dispatched = true;
                let selected: bool = self.call(
                    &parent,
                    "org.a11y.atspi.Selection",
                    "SelectChild",
                    &(index,),
                )?;
                if !selected {
                    return Err(Failure::new("ACTION_FAILED", "native selection rejected"));
                }
                return Ok(());
            }
        }
        let desired = if action == "check" || action == "uncheck" || action == "toggle" {
            "toggle"
        } else {
            action
        };
        let count = i32::try_from(self.property(object, "org.a11y.atspi.Action", "NActions")?)
            .map_err(|_| Failure::new("UNSUPPORTED", "native action interface unavailable"))?;
        if !(0..=64).contains(&count) {
            return Err(Failure::new("LIMIT_EXCEEDED", "too many native actions"));
        }
        let click_toggles = if desired == "toggle" {
            let words: Vec<u32> = self.call(object, ACCESSIBLE, "GetState", &())?;
            matches!(role, "check box" | "toggle button")
                || words.get(1).is_some_and(|w| w & (1 << 9) != 0)
        } else {
            false
        };
        let mut chosen = None;
        for index in 0..count {
            let name: String = self.call(object, "org.a11y.atspi.Action", "GetName", &(index,))?;
            if native_action_matches(desired, &name, click_toggles) {
                chosen = Some(index);
                break;
            }
        }
        let index = chosen.ok_or_else(|| {
            Failure::new(
                "UNSUPPORTED",
                "appropriate accessibility action unavailable",
            )
        })?;
        *dispatched = true;
        let success: bool = self.call(object, "org.a11y.atspi.Action", "DoAction", &(index,))?;
        if !success {
            return Err(Failure::new(
                "ACTION_FAILED",
                "native action returned false",
            ));
        }
        Ok(())
    }
    pub fn handle(&mut self, op: &str, data: &Value) -> Result<Value> {
        let id = data["id"].as_str().unwrap_or("");
        match op {
            "windows" => self.windows(),
            "read" => {
                let window = self.resolve(data["window"].as_str().unwrap_or(""))?;
                let element = self.resolve(id)?;
                if element.window != Self::object(&window)? {
                    return Err(Failure::new("STALE_REF", "window mismatch"));
                }
                serde_json::to_value(self.node(id)?).map_err(error)
            }
            "child" => {
                let parent = self.resolve(id)?;
                let object = Self::object(&parent)?;
                let index = i32::try_from(
                    data["index"]
                        .as_u64()
                        .ok_or_else(|| Failure::invalid("child index"))?,
                )
                .map_err(error)?;
                let child: Object = self.call(&object, ACCESSIBLE, "GetChildAtIndex", &(index,))?;
                let id = self.remember(&child, &parent.window)?;
                serde_json::to_value(self.node(&id)?).map_err(error)
            }
            "retain" => {
                let ids = data["ids"]
                    .as_array()
                    .ok_or_else(|| Failure::invalid("retain ids"))?;
                self.refs
                    .retain(|id, _| ids.iter().any(|v| v.as_str() == Some(id)));
                Ok(json!(true))
            }
            "capture" => {
                let target = if id.is_empty() {
                    None
                } else {
                    Some((self.node(id)?, self.resolve(id)?.pid))
                };
                super::x11::capture(
                    target.as_ref().map(|(n, p)| (n, *p)),
                    data["path"]
                        .as_str()
                        .ok_or_else(|| Failure::invalid("capture path"))?,
                )
            }
            "input_event" => {
                let node = self.node(id)?;
                let expected: crate::Rect = serde_json::from_value(data["bounds"].clone())
                    .map_err(|_| Failure::invalid("input geometry"))?;
                if node.bounds != expected {
                    return Err(Failure::new(
                        "STALE_REF",
                        "window geometry changed before input",
                    ));
                }
                let input: crate::Input = serde_json::from_value(data["input"].clone())
                    .map_err(|_| Failure::invalid("input event"))?;
                super::x11::post(&input, Some((&node, self.resolve(id)?.pid)))
            }
            "prepare_input" => {
                let mut fields = data
                    .as_object()
                    .ok_or_else(|| Failure::invalid("input plan"))?
                    .clone();
                fields.remove("id");
                let request = Request::parse(&Value::Object(fields))?;
                let target = if id.is_empty() {
                    None
                } else {
                    Some((self.node(id)?, self.resolve(id)?.pid))
                };
                super::x11::prepare(&request, target.as_ref().map(|(n, p)| (n, *p)))
            }
            "act" => {
                let mut fields = data
                    .as_object()
                    .ok_or_else(|| Failure::invalid("action request"))?
                    .clone();
                fields.remove("id");
                let request = Request::parse(&Value::Object(fields))?;
                if request.action() == "launch" {
                    return Err(Failure::new("INTERNAL", "launchers belong to the parent"));
                }
                if request.action().starts_with("physical_")
                    || matches!(request.action(), "press" | "close_app" | "focus_window")
                {
                    let target = if id.is_empty() {
                        None
                    } else {
                        Some((self.node(id)?, self.resolve(id)?.pid))
                    };
                    return super::x11::act(&request, target.as_ref().map(|(n, p)| (n, *p)));
                }
                self.semantic(&request, id)
            }
            _ => Err(Failure::invalid("unknown worker operation")),
        }
    }
}
fn native_action_matches(desired: &str, native: &str, click_toggles: bool) -> bool {
    action_verb(native) == Some(desired)
        || desired == "toggle" && click_toggles && action_verb(native) == Some("click")
}
fn action_verb(name: &str) -> Option<&'static str> {
    match name.to_lowercase().as_str() {
        "click" | "press" | "activate" => Some("click"),
        "toggle" => Some("toggle"),
        "showmenu" | "show menu" | "context menu" => Some("context_menu"),
        "expand" => Some("expand"),
        "collapse" => Some("collapse"),
        "select" => Some("select"),
        _ => None,
    }
}
fn text_units(toolkit: &str, text: &str) -> Result<i32> {
    i32::try_from(if toolkit.contains("qt") {
        text.encode_utf16().count()
    } else if toolkit.contains("gtk") {
        text.len()
    } else {
        return Err(Failure::new(
            "UNSUPPORTED",
            "unknown toolkit text units; use explicit physical_type",
        ));
    })
    .map_err(error)
}
/// the executable behind a window's process. a path over 1024 bytes or not
/// UTF-8 is left out, so every reported path fits a `wait_window` filter.
fn executable(pid: u32) -> Option<String> {
    let mut path = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()?
        .into_os_string()
        .into_string()
        .ok()?;
    // a rebuilt binary keeps running from its old inode; the path still
    // names where the process started.
    if let Some(kept) = path.strip_suffix(" (deleted)") {
        path.truncate(kept.len());
    }
    (path.len() <= 1024).then_some(path)
}
pub(super) fn launch_info(app: &str) -> Result<Value> {
    if app.contains('/') || app.contains("..") || !app.ends_with(".desktop") {
        return Err(Failure::invalid(
            "launch app must be an installed desktop-entry filename ending .desktop",
        ));
    }
    let mut paths = std::env::var_os("XDG_DATA_DIRS").map_or_else(
        || {
            vec![
                std::path::PathBuf::from("/usr/local/share"),
                std::path::PathBuf::from("/usr/share"),
            ]
        },
        |v| {
            std::env::split_paths(&v)
                .filter(|p| p.is_absolute())
                .collect()
        },
    );
    if let Some(home) = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        })
    {
        paths.insert(0, home);
    }
    let path = paths
        .iter()
        .map(|p| p.join("applications").join(app))
        .find(|p| p.is_file())
        .ok_or_else(|| Failure::new("APP_NOT_FOUND", "installed desktop entry not found"))?;
    Ok(json!({"desktop_entry":path}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use zbus::zvariant::{ObjectPath, Value as Variant};

    /// What `test.app2` does after it has said how many windows it has.
    #[derive(Clone, Copy, PartialEq)]
    enum Second {
        Answers,
        Hangs,
        LongTitle,
        LongName,
        ManyWindows,
        Shifted,
        BusyBounds,
        /// Its window closed: the bus gives a null object.
        Closes,
        /// Its window goes between two calls that ask about it.
        Vanishes,
        Exits,
        /// Another object took its window's place.
        Changes,
    }
    /// Answers one accessibility call as three apps with a window each would.
    fn answer(bus: &Connection, call: &zbus::Message, second: Second) -> zbus::Result<()> {
        const ROOT: &str = "/org/a11y/atspi/accessible/root";
        let header = call.header();
        let to = header.destination().unwrap().to_string();
        let path = header.path().unwrap().to_string();
        let object = |name, path| (name, ObjectPath::try_from(path).unwrap());
        let gone = |name: &str| name.is_empty() || name == "test.app2" && second == Second::Exits;
        let no_owner = "org.freedesktop.DBus.Error.NameHasNoOwner";
        let member = header.member().unwrap();
        let counts = path == ROOT && member.as_str() == "Get";
        if to == "test.app2" && !counts && second == Second::Hangs {
            return Ok(());
        }
        if to == "test.app2" && !counts && second == Second::Exits {
            return bus.reply_error(&header, no_owner, &"");
        }
        match member.as_str() {
            "GetNameOwner" | "GetConnectionUnixProcessID" => {
                let name: String = call.body().deserialize()?;
                if gone(&name) {
                    bus.reply_error(&header, no_owner, &"")
                } else if member.as_str() == "GetNameOwner" {
                    bus.reply(&header, &name)
                } else {
                    bus.reply(&header, &std::process::id())
                }
            }
            "GetChildAtIndex" if to == "org.a11y.atspi.Registry" => {
                let index: i32 = call.body().deserialize()?;
                let app = ["test.app1", "test.app2", "test.app3"][usize::try_from(index).unwrap()];
                bus.reply(&header, &object(app, ROOT))
            }
            "GetChildAtIndex" if to == "test.app2" && second == Second::Closes => {
                bus.reply(&header, &object("", NULL))
            }
            "GetChildAtIndex" if to == "test.app2" && second == Second::Shifted => {
                let index: i32 = call.body().deserialize()?;
                if index == 0 {
                    bus.reply(&header, &object(&to, "/window"))
                } else {
                    // the first window closed and the second shifted into its slot.
                    bus.reply(&header, &object("", NULL))
                }
            }
            "GetChildAtIndex" if to == "test.app2" && second == Second::BusyBounds => {
                let index: i32 = call.body().deserialize()?;
                assert_eq!(index, 0, "a timeout must end the scan of this app");
                bus.reply(&header, &object(&to, "/window"))
            }
            "GetChildAtIndex" => bus.reply(&header, &object(&to, "/window")),
            "GetApplication" => bus.reply(&header, &object(&to, ROOT)),
            "GetRoleName" if to == "test.app2" && second == Second::Vanishes => {
                bus.reply_error(&header, "org.freedesktop.DBus.Error.UnknownObject", &"")
            }
            "GetRoleName" if to == "test.app2" && second == Second::Changes => {
                bus.reply(&header, &"dialog")
            }
            "GetRoleName" => bus.reply(&header, &"frame"),
            "GetState" => bus.reply(&header, &vec![0u32, 0]),
            "GetInterfaces" if to == "test.app2" && second == Second::BusyBounds => {
                bus.reply(&header, &vec!["org.a11y.atspi.Component"])
            }
            "GetExtents" if to == "test.app2" && second == Second::BusyBounds => Ok(()),
            "GetInterfaces" => bus.reply(&header, &Vec::<String>::new()),
            "Get" => {
                let (_, name): (String, String) = call.body().deserialize()?;
                let value = match name.as_str() {
                    "ChildCount" if to == "org.a11y.atspi.Registry" => Variant::from(3),
                    "ChildCount" if to == "test.app2" && path == ROOT => {
                        Variant::from(match second {
                            Second::Shifted | Second::BusyBounds => 2,
                            Second::ManyWindows => 257,
                            _ => 1,
                        })
                    }
                    "ChildCount" => Variant::from(i32::from(path == ROOT)),
                    "Parent" => Variant::from(object(&to, ROOT)),
                    "Name"
                        if to == "test.app2"
                            && ((second == Second::LongName && path == ROOT)
                                || (second == Second::LongTitle && path == "/window")) =>
                    {
                        Variant::from("a".repeat(513))
                    }
                    "Name" => Variant::from(to.as_str()),
                    _ => Variant::from(""),
                };
                bus.reply(&header, &value)
            }
            other => panic!("unexpected call {other}"),
        }
    }
    /// Those apps on a bus of their own, for as long as `test` runs.
    fn with_apps(test: impl FnOnce(&mut Atspi, &Mutex<Second>)) {
        let second = Mutex::new(Second::Answers);
        let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let (listening, ready) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let second = &second;
            scope.spawn(move || {
                let bus = Builder::async_io_unix_stream(server)
                    .server(guid)
                    .unwrap()
                    .p2p()
                    .build()
                    .unwrap();
                // a call that arrives before the iterator exists is lost.
                let calls = zbus::blocking::MessageIterator::from(&bus);
                listening.send(()).unwrap();
                for call in calls.map_while(std::result::Result::ok) {
                    let now = *second.lock().unwrap();
                    answer(&bus, &call, now).unwrap();
                }
            });
            let bus = Builder::async_io_unix_stream(client)
                .p2p()
                .method_timeout(Duration::from_millis(300))
                .build()
                .unwrap();
            ready.recv().unwrap();
            let refs = HashMap::new();
            test(&mut Atspi { bus, refs }, second);
        });
    }
    fn listed(apps: &mut Atspi) -> (Vec<Node>, Vec<u32>) {
        let mut listing = apps.windows().unwrap();
        (
            serde_json::from_value(listing["windows"].take()).unwrap(),
            serde_json::from_value(listing["unread"].take()).unwrap(),
        )
    }

    #[test]
    fn an_app_that_cannot_give_its_window_hides_only_its_own() {
        let pid = std::process::id();
        with_apps(|apps, second| {
            for (now, titles, unread) in [
                (
                    Second::Answers,
                    &["test.app1", "test.app2", "test.app3"][..],
                    vec![],
                ),
                (Second::Hangs, &["test.app1", "test.app3"], vec![pid]),
                (Second::Closes, &["test.app1", "test.app3"], vec![]),
                (Second::Exits, &["test.app1", "test.app3"], vec![]),
                (Second::Vanishes, &["test.app1", "test.app3"], vec![pid]),
            ] {
                *second.lock().unwrap() = now;
                let (windows, missed) = listed(apps);
                let found: Vec<_> = windows.iter().map(|window| &window.title).collect();
                assert_eq!(found, titles);
                assert_eq!(missed, unread);
            }
        });
    }

    #[test]
    fn oversized_labels_leave_other_apps_visible_but_window_limits_still_apply() {
        with_apps(|apps, second| {
            for now in [Second::LongTitle, Second::LongName] {
                *second.lock().unwrap() = now;
                let (windows, missed) = listed(apps);
                let titles: Vec<_> = windows.iter().map(|window| &window.title).collect();
                assert_eq!(titles, ["test.app1", "test.app3"]);
                assert_eq!(missed, [std::process::id()]);
            }
            *second.lock().unwrap() = Second::ManyWindows;
            assert_eq!(apps.windows().unwrap_err().code, "LIMIT_EXCEEDED");
        });
    }

    #[test]
    fn a_null_slot_after_a_shift_can_hide_a_window() {
        with_apps(|apps, second| {
            *second.lock().unwrap() = Second::Shifted;
            let (_, missed) = listed(apps);
            assert_eq!(missed, [std::process::id()]);
        });
    }

    #[test]
    fn stalled_geometry_skips_the_rest_of_that_app() {
        with_apps(|apps, second| {
            *second.lock().unwrap() = Second::BusyBounds;
            let (windows, missed) = listed(apps);
            assert_eq!(missed, [std::process::id()]);
            assert_eq!(windows.len(), 2);
        });
    }

    #[test]
    fn retained_window_reads_keep_retryable_label_limits() {
        with_apps(|apps, second| {
            let (windows, _) = listed(apps);
            let id = &windows[1].id;
            let read = json!({"window":id, "id":id});
            for now in [Second::LongTitle, Second::LongName] {
                *second.lock().unwrap() = now;
                let error = apps.handle("read", &read).unwrap_err();
                assert_eq!(error.code, "LIMIT_EXCEEDED");
                assert!(!error.reset);
            }
            *second.lock().unwrap() = Second::Answers;
            assert_eq!(apps.handle("read", &read).unwrap()["title"], "test.app2");
        });
    }

    #[test]
    fn retained_window_reads_allow_missing_geometry() {
        with_apps(|apps, second| {
            let (windows, _) = listed(apps);
            let id = &windows[1].id;
            *second.lock().unwrap() = Second::BusyBounds;
            let read = json!({"window":id, "id":id});
            let node: Node = serde_json::from_value(apps.handle("read", &read).unwrap()).unwrap();
            assert_eq!(node.id, *id);
            assert_eq!(node.bounds, crate::Rect::default());
            assert!(apps.resolve(&windows[0].id).is_ok());
        });
    }

    #[test]
    fn a_ref_from_before_a_partial_listing_is_checked_before_use() {
        with_apps(|apps, second| {
            let (windows, _) = listed(apps);
            let [first, kept, _] = &windows[..] else {
                panic!("three windows");
            };
            for (now, code) in [
                (Second::Hangs, "TIMEOUT"),
                (Second::Exits, "STALE_REF"),
                (Second::Vanishes, "STALE_REF"),
                (Second::Changes, "STALE_REF"),
            ] {
                *second.lock().unwrap() = now;
                listed(apps);
                assert_eq!(apps.resolve(&kept.id).err().unwrap().code, code);
                assert!(apps.resolve(&first.id).is_ok());
            }
            *second.lock().unwrap() = Second::Answers;
            assert!(apps.resolve(&kept.id).is_ok());
        });
    }
    #[test]
    fn toolkit_insert_units_are_distinct() {
        assert_eq!(text_units("gtk", "aé😀").unwrap(), 7);
        assert_eq!(text_units("qt", "aé😀").unwrap(), 4);
        assert!(text_units("unknown", "aé😀").is_err());
    }
    #[test]
    fn lost_bus_connections_request_ref_reset() {
        for kind in [std::io::ErrorKind::BrokenPipe, std::io::ErrorKind::TimedOut] {
            let error = bus_error(zbus::Error::InputOutput(std::sync::Arc::new(
                std::io::Error::from(kind),
            )));
            assert!(error.reset);
            assert_eq!(error.delivery, "not_delivered");
            assert_eq!(
                error.code,
                if kind == std::io::ErrorKind::TimedOut {
                    "TIMEOUT"
                } else {
                    "ACTION_FAILED"
                }
            );
        }
    }
    #[test]
    fn executable_resolves_from_the_process_id() {
        let own = std::env::current_exe().unwrap();
        assert_eq!(
            executable(std::process::id()).as_deref(),
            own.to_str(),
            "/proc/<pid>/exe names this test binary"
        );
        // pid 0 has no /proc entry; the row leaves the path out.
        assert_eq!(executable(0), None);
    }
    #[test]
    fn executable_of_a_rebuilt_binary_keeps_its_path() {
        use std::io::BufRead;
        let directory = tempfile::tempdir().unwrap();
        let copy = directory.path().join("viewer");
        std::fs::copy("/bin/sh", &copy).unwrap();
        // a parallel test's fork holds the copy's write descriptor until that
        // child execs, which no event announces; retry for up to a second.
        let mut attempts = 0;
        let mut child = loop {
            match std::process::Command::new(&copy)
                .args(["-c", "echo ready; read line"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
            {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 200 => {
                    attempts += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                spawned => break spawned.expect("spawn the copied shell"),
            }
        };
        // spawn can return before the exec; the shell's first line proves it
        // runs, and it then blocks on stdin until the pipe closes.
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "ready\n");
        std::fs::remove_file(&copy).unwrap();
        let resolved = executable(child.id());
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(resolved.as_deref(), copy.to_str());
    }
    #[test]
    fn ordinary_click_is_not_a_toggle() {
        assert!(!native_action_matches("toggle", "click", false));
        assert!(native_action_matches("toggle", "click", true));
        assert!(native_action_matches("toggle", "toggle", false));
        assert!(!native_action_matches("click", "toggle", true));
    }
}
