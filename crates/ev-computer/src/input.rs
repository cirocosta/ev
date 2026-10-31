use crate::{Error, Point, Request, Window};
use serde::Serialize;
#[derive(Clone, Debug, Default, serde::Deserialize, Serialize)]
pub(crate) struct Input {
    pub kind: String,
    pub point: Point,
    pub button: u32,
    pub count: u32,
    pub key: u16,
    pub flags: u64,
    pub text: String,
    pub dx: i32,
    pub dy: i32,
}
impl Input {
    fn kind(kind: &str) -> Self {
        Self {
            kind: kind.into(),
            ..Self::default()
        }
    }
    pub fn point(&self) -> Option<Point> {
        if matches!(
            self.kind.as_str(),
            "move" | "down" | "up" | "drag" | "scroll"
        ) {
            Some(self.point)
        } else {
            None
        }
    }
    pub fn release(&self) -> Option<Self> {
        let kind = match self.kind.as_str() {
            "down" => "up",
            "key_down" => "key_up",
            "text_down" => "text_up",
            _ => return None,
        };
        let mut value = self.clone();
        value.kind = kind.into();
        if kind == "text_up" {
            // cleanup may follow focus theft; never carry the prompt to another app.
            value.text.clear();
        }
        Some(value)
    }
}
fn key_code(key: &str) -> Option<u16> {
    Some(match key {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "backspace" => 51,
        "escape" => 53,
        "f1" => 122,
        "f2" => 120,
        "f3" => 99,
        "f4" => 118,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f8" => 100,
        "f9" => 101,
        "f10" => 109,
        "f11" => 103,
        "f12" => 111,
        "home" => 115,
        "pageup" => 116,
        "delete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    })
}
fn modifier(name: &str) -> Option<(u16, u64)> {
    match name {
        "cmd" => Some((55, 1 << 20)),
        "shift" => Some((56, 1 << 17)),
        "option" => Some((58, 1 << 19)),
        "control" => Some((59, 1 << 18)),
        _ => None,
    }
}
pub(crate) fn key_inputs(chord: &str) -> Result<Vec<Input>, Error> {
    let chord = chord.to_lowercase();
    let parts = chord.split('+').collect::<Vec<_>>();
    if parts.len() > 5 {
        return Err(
            "key needs one named key and optional Cmd/Shift/Option/Control modifiers".into(),
        );
    }
    let key=key_code(parts[parts.len()-1]).ok_or("unsupported key; use a letter, digit, Enter, Tab, Escape, Space, arrow, navigation key or F1..F12, with optional Cmd/Shift/Option/Control prefixes")?;
    let mut flags = 0;
    let mut output = Vec::new();
    for name in &parts[..parts.len() - 1] {
        let (code, flag) =
            modifier(name).ok_or("key modifiers must be distinct Cmd, Shift, Option or Control")?;
        if flags & flag != 0 {
            return Err("key modifiers must be distinct Cmd, Shift, Option or Control".into());
        }
        flags |= flag;
        output.push(Input {
            key: code,
            flags,
            ..Input::kind("key_down")
        });
    }
    output.push(Input {
        key,
        flags,
        ..Input::kind("key_down")
    });
    output.push(Input {
        key,
        flags,
        ..Input::kind("key_up")
    });
    for name in parts[..parts.len() - 1].iter().rev() {
        let (code, flag) = modifier(name).expect("validated modifier");
        flags &= !flag;
        output.push(Input {
            key: code,
            flags,
            ..Input::kind("key_up")
        });
    }
    Ok(output)
}
pub(crate) fn inputs(request: &Request, window: &Window) -> Result<Vec<Input>, Error> {
    if request.action == "press" {
        return key_inputs(&request.key);
    }
    if request.action == "type" {
        return Ok(text_inputs(&request.text));
    }
    let point = window.local(request.x, request.y)?;
    let move_ = Input {
        point,
        ..Input::kind("move")
    };
    match request.action.as_str() {
        "move" => Ok(vec![move_]),
        "click" => {
            let button = u32::from(request.button == "right");
            let mut output = vec![move_];
            for count in 1..=request.count.max(1) {
                output.push(Input {
                    point,
                    button,
                    count,
                    ..Input::kind("down")
                });
                output.push(Input {
                    point,
                    button,
                    count,
                    ..Input::kind("up")
                });
            }
            Ok(output)
        }
        "scroll" => {
            let amount = if request.amount == 0 {
                600
            } else {
                request.amount
            };
            let amount = i32::try_from(amount).map_err(|_| "scroll amount exceeds native range")?;
            let (dx, dy) = match request.direction.as_str() {
                "up" => (0, amount),
                "down" => (0, -amount),
                "left" => (amount, 0),
                "right" => (-amount, 0),
                _ => return Err("invalid scroll direction".into()),
            };
            Ok(vec![
                move_,
                Input {
                    point,
                    dx,
                    dy,
                    ..Input::kind("scroll")
                },
            ])
        }
        "drag" => {
            let to = window.local(request.to_x, request.to_y)?;
            let mut output = vec![
                move_,
                Input {
                    point,
                    count: 1,
                    ..Input::kind("down")
                },
            ];
            for step in 1..=12 {
                let fraction = f64::from(step) / 12.0;
                output.push(Input {
                    point: Point {
                        x: point.x + (to.x - point.x) * fraction,
                        y: point.y + (to.y - point.y) * fraction,
                    },
                    count: 1,
                    ..Input::kind("drag")
                });
            }
            output.push(Input {
                point: to,
                count: 1,
                ..Input::kind("up")
            });
            Ok(output)
        }
        _ => Err("unsupported input action".into()),
    }
}

fn text_inputs(text: &str) -> Vec<Input> {
    if text.is_empty() {
        return Vec::new();
    }
    // Unicode strings avoid per-scalar helper launches and preserve grapheme boundaries.
    vec![
        Input {
            text: text.into(),
            ..Input::kind("text_down")
        },
        Input::kind("text_up"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_text_is_one_unicode_pair_with_a_payload_free_release() {
        let text = "a👩‍🔬e\u{301}\nZ";
        let events = text_inputs(text);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "text_down");
        assert_eq!(events[0].text, text);
        assert_eq!(events[1].kind, "text_up");
        assert_eq!(events[1].text, "");
        let release = events[0].release().unwrap();
        assert_eq!(release.kind, events[1].kind);
        assert_eq!(release.text, "");
    }

    #[test]
    fn maximum_text_preserves_its_suffix_without_scalar_splitting() {
        let text = format!("{}end", "x".repeat(4093));
        let events = text_inputs(&text);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].text, text);
        assert!(text_inputs("").is_empty());
    }

    #[test]
    fn modifier_release_restores_prior_flags() {
        let events = key_inputs("Cmd+Shift+A").unwrap();
        assert_eq!(events.len(), 6);
        assert_eq!(events[3].kind, "key_up");
        assert_eq!(events[4].flags, 1 << 20);
        assert_eq!(events[5].flags, 0);
        assert!(key_inputs("cmd+cmd+a").is_err());
        assert!(key_inputs("a+b").is_err());
        assert!(key_inputs("ctrl+a").is_err());
    }
}
