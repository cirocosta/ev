//! The tabs visited, for the toolbar's Back and Forward.
//!
//! Each change of the active tab is a visit; Back goes to the tab before
//! and Forward undoes it, until a new visit clears what Forward kept, as
//! in a browser. The old viewer keeps 32 visits. A visit to a session that
//! was closed since opens it again.

use ev_live::SessionKey;

/// How many visits Back remembers (old `history.rs`).
const LIMIT: usize = 32;

/// The visits.
#[derive(Default)]
pub struct History {
    back: Vec<SessionKey>,
    forward: Vec<SessionKey>,
    current: Option<SessionKey>,
    /// The next visit comes from Back or Forward: it is not a new one.
    restoring: bool,
}

impl History {
    /// The active tab is now `to`.
    pub fn visit(&mut self, to: Option<&SessionKey>) {
        if std::mem::take(&mut self.restoring) {
            self.current = to.cloned();
            return;
        }
        if self.current.as_ref() == to {
            return;
        }
        if let Some(from) = self.current.take() {
            if self.back.len() == LIMIT {
                self.back.remove(0);
            }
            self.back.push(from);
        }
        self.forward.clear();
        self.current = to.cloned();
    }

    /// There is a visit to go back to.
    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    /// There is a visit to go forward to.
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// The session to show for Back; the next `visit` is the one it asked
    /// for.
    pub fn back(&mut self) -> Option<SessionKey> {
        let to = self.back.pop()?;
        if let Some(from) = self.current.take() {
            self.forward.push(from);
        }
        self.restoring = true;
        Some(to)
    }

    /// The session to show for Forward.
    pub fn forward(&mut self) -> Option<SessionKey> {
        let to = self.forward.pop()?;
        if let Some(from) = self.current.take() {
            self.back.push(from);
        }
        self.restoring = true;
        Some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str) -> SessionKey {
        SessionKey::new("m", id)
    }

    #[test]
    fn back_and_forward_walk_the_visits_and_a_new_visit_clears_forward() {
        let mut h = History::default();
        assert!(!h.can_back() && !h.can_forward());
        for id in ["a", "b", "c"] {
            h.visit(Some(&key(id)));
        }
        assert!(h.can_back() && !h.can_forward());
        assert_eq!(h.back(), Some(key("b")));
        h.visit(Some(&key("b")));
        assert_eq!(h.back(), Some(key("a")));
        h.visit(Some(&key("a")));
        assert!(!h.can_back() && h.can_forward());
        assert_eq!(h.forward(), Some(key("b")));
        h.visit(Some(&key("b")));
        // a visit of its own drops what Forward kept
        h.visit(Some(&key("d")));
        assert!(!h.can_forward());
        assert_eq!(h.back(), Some(key("b")));
    }

    #[test]
    fn the_same_tab_twice_is_one_visit_and_the_list_is_bounded() {
        let mut h = History::default();
        h.visit(Some(&key("a")));
        h.visit(Some(&key("a")));
        assert!(!h.can_back());
        for n in 0..50 {
            h.visit(Some(&key(&format!("s{n}"))));
        }
        let mut steps = 0;
        while h.back().is_some() {
            h.visit(None);
            steps += 1;
        }
        assert_eq!(steps, LIMIT);
    }
}
