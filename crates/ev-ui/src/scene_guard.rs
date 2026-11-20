//! Experimental conservative routing between separately built and
//! displayed scenes. Only a presenter with an event-time display signal
//! can opt in; GPU completion and native swap return do not qualify.

use ev_draw::geom::{Point, Rect};
use ev_host::{Pointer, PointerKind, Time};

use crate::id::Id;
use crate::node::{Table, flag};
use crate::present::Presenter;
use crate::style::Role;

const HISTORY: usize = 4;
const MAX_HITS: usize = 2048;

#[derive(Clone, Copy, PartialEq)]
struct Hit {
    id: Id,
    rect: Rect,
    clip: Rect,
    flags: u16,
    role: Role,
    focus: Option<Id>,
}

impl Hit {
    fn at(table: &Table, i: usize) -> Self {
        let d = &table.decl[i];
        Self {
            id: d.id,
            rect: table.rect(i),
            clip: table.clip[i],
            flags: table.hot[i].flags,
            role: d.role,
            focus: d.pointer_focus,
        }
    }

    fn matches(self, at: Point) -> bool {
        self.rect.contains(at) && self.clip.contains(at)
    }

    /// Controls whose semantic identity and local mapping the toolkit
    /// knows. A reserved feed/editor surface also has app-owned row or
    /// text geometry: its mere node ID does not prove semantic equality.
    fn stable_control(self) -> bool {
        self.role == Role::Button
            && self.flags & flag::HIT != 0
            && self.flags & (flag::FLOAT | flag::WHEEL | flag::TRACK_POINTER | flag::DRAG_HANDLE)
                == 0
    }
}

#[derive(Default)]
struct Scene {
    serial: u64,
    overflow: bool,
    modal: Option<Id>,
    hits: Vec<(u32, bool, Hit)>,
}

fn modal(table: &Table) -> Option<Id> {
    table.modal_root().map(|i| table.id(i))
}

impl Scene {
    fn save(&mut self, serial: u64, table: &Table) {
        self.serial = serial;
        self.modal = modal(table);
        self.overflow = false;
        self.hits.clear();
        let floor = table.modal_root().map_or(0, |i| table.decl[i].unit);
        for (i, hot) in table.hot.iter().enumerate() {
            if hot.flags & (flag::HIT | flag::FLOAT) == 0 {
                continue;
            }
            let u = table.decl[i].unit;
            if u < floor {
                continue;
            }
            let hit = Hit::at(table, i);
            if hit.rect.is_empty() || hit.clip.is_empty() {
                continue;
            }
            if self.hits.len() == MAX_HITS {
                self.overflow = true;
                self.hits.clear();
                return;
            }
            let Some(unit) = table.units.get(u as usize) else {
                self.overflow = true;
                self.hits.clear();
                return;
            };
            self.hits.push((u, unit.in_float, hit));
        }
    }

    fn hit(&self, at: Point) -> Option<Hit> {
        // Greatest unit/later node wins in each pass, floats first:
        // identical precedence to Table::topmost. max_by_key uses the
        // last matching entry when keys tie.
        self.hits
            .iter()
            .filter(|(_, _, hit)| hit.matches(at))
            .max_by_key(|(unit, floating, _)| (*floating, *unit))
            .map(|(_, _, hit)| *hit)
    }
}

#[derive(Default)]
pub(crate) struct SceneGuard {
    scenes: [Scene; HISTORY],
    next: usize,
    current: Option<u64>,
    press: Option<(u64, Option<Hit>)>,
}

impl SceneGuard {
    pub fn commit(&mut self, submitted: Option<u64>, table: &Table) {
        self.current = submitted;
        if let Some(serial) = submitted {
            self.scenes[self.next].save(serial, table);
            self.next = (self.next + 1) % HISTORY;
        }
    }

    pub fn has_press(&self) -> bool {
        self.press.is_some()
    }

    pub fn invalidate(&mut self) {
        self.current = None;
        self.press = None;
        for scene in &mut self.scenes {
            scene.serial = 0;
        }
    }

    /// Returns false before either input-routing path can reinterpret the
    /// event. The caller cancels any toolkit press when rejecting it.
    pub fn allow(&mut self, presenter: &impl Presenter, table: &Table, p: &Pointer) -> bool {
        if !matches!(
            p.kind,
            PointerKind::Down | PointerKind::Moved | PointerKind::Up
        ) || p
            .button
            .is_some_and(|button| button != ev_host::Button::Left)
        {
            return true;
        }
        if p.kind == PointerKind::Moved && p.button.is_none() {
            return true; // passive hover never activates a control
        }
        if !p.position.0.is_finite() || !p.position.1.is_finite() {
            self.press = None;
            return false;
        }
        let Some(serial) = (p.time != Time::default())
            .then(|| presenter.pointer_scene_at(p.time))
            .flatten()
            .filter(|&s| s != 0)
        else {
            self.press = None;
            return false;
        };
        let at = Point::new(p.position.0, p.position.1);
        let same_scene = Some(serial) == self.current;
        let live_hit = || table.hit(at).map(|i| Hit::at(table, i));
        let eligible = || {
            let shown = self.scenes.iter().find(|s| s.serial == serial)?;
            if shown.overflow || shown.modal != modal(table) {
                return None;
            }
            let visible = shown.hit(at).filter(|h| h.stable_control())?;
            (Some(visible) == live_hit()).then_some(visible)
        };
        if p.kind == PointerKind::Down {
            self.press = if same_scene {
                Some((serial, live_hit()))
            } else {
                eligible().map(|hit| (serial, Some(hit)))
            };
            return self.press.is_some();
        }
        let Some((pressed_scene, pressed)) = self.press else {
            return false;
        };
        let allowed = if same_scene && serial == pressed_scene {
            true
        } else {
            // Never turn a release or held motion into an action on a
            // different control, even if a newer frame is now visible.
            pressed.is_some_and(|hit| {
                hit.stable_control()
                    && Some(hit) == if same_scene { live_hit() } else { eligible() }
            })
        };
        if !allowed || p.kind == PointerKind::Up {
            self.press = None;
        }
        allowed
    }
}
