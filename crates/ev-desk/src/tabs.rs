//! The open tabs: which sessions are open, which one is active, which
//! were closed lately, and who goes when there are too many.
//!
//! The policy is the product's: at most [`MAX_TABS`] tabs are open, and
//! opening one more closes the least recently used (the tab that was
//! active longest ago, never the active one). A closed tab, evicted or
//! not, goes on a stack that "Reopen Closed Tab" pops. Closing the active
//! tab activates the most recently used one that is left.
//!
//! The list is generic over what a tab holds, so the policy tests without
//! a window. It owns no session state and does no I/O: the caller opens
//! and releases the session's follow when a tab comes or goes.

use std::collections::VecDeque;

use ev_live::SessionKey;

/// The most tabs open at once.
pub const MAX_TABS: usize = 12;
/// How many closed tabs "Reopen Closed Tab" remembers.
pub const REOPEN: usize = 12;

/// One open tab.
pub struct Tab<T> {
    /// The session it shows.
    pub key: SessionKey,
    /// Names the tab for good: tabs move and close, so ids of the window's
    /// nodes come from this and never from a position.
    pub serial: u64,
    /// When the tab was last active, for the least-recently-used choice.
    stamp: u64,
    /// What the application keeps for the tab.
    pub data: T,
}

/// What `open` did.
pub struct Opened<T> {
    /// Where the session's tab is now.
    pub index: usize,
    /// The tab was made by this call.
    pub created: bool,
    /// The tab the limit pushed out, for the caller to release.
    pub evicted: Option<Tab<T>>,
}

/// The tabs, left to right.
#[allow(clippy::struct_field_names)]
pub struct Tabs<T> {
    tabs: Vec<Tab<T>>,
    active: Option<usize>,
    clock: u64,
    serial: u64,
    limit: usize,
    closed: VecDeque<SessionKey>,
}

impl<T> Default for Tabs<T> {
    fn default() -> Self {
        Self::new(MAX_TABS)
    }
}

impl<T> Tabs<T> {
    /// An empty list that holds at most `limit` tabs.
    pub fn new(limit: usize) -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
            clock: 0,
            serial: 0,
            limit: limit.max(1),
            closed: VecDeque::new(),
        }
    }

    /// How many tabs are open.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether no tab is open.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// The active tab's index.
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// The tab at `index`.
    pub fn get(&self, index: usize) -> Option<&Tab<T>> {
        self.tabs.get(index)
    }

    /// The tab at `index`, to change.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut Tab<T>> {
        self.tabs.get_mut(index)
    }

    /// The active tab.
    pub fn active_tab(&self) -> Option<&Tab<T>> {
        self.tabs.get(self.active?)
    }

    /// The active tab, to change.
    pub fn active_tab_mut(&mut self) -> Option<&mut Tab<T>> {
        let at = self.active?;
        self.tabs.get_mut(at)
    }

    /// The tabs, left to right.
    pub fn iter(&self) -> impl Iterator<Item = &Tab<T>> {
        self.tabs.iter()
    }

    /// The tabs, to change.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Tab<T>> {
        self.tabs.iter_mut()
    }

    /// Where the session's tab is.
    pub fn find(&self, key: &SessionKey) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.key == *key)
    }

    /// Resolves a stable runtime serial at the point of use.
    pub fn find_serial(&self, serial: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.serial == serial)
    }

    /// The application's focused-owner compatibility projection.
    pub(crate) fn derive_active(&mut self, active: Option<usize>) {
        if let Some(at) = active {
            self.activate(at);
        } else {
            self.active = None;
        }
    }

    /// The sessions closed lately, newest last.
    pub fn closed(&self) -> impl Iterator<Item = &SessionKey> {
        self.closed.iter()
    }

    /// Activates the session's tab, making it with `make` (given the
    /// tab's serial) when there is none. A new tab goes at the end; when
    /// the limit is reached the least recently used tab is closed first.
    pub fn open(&mut self, key: &SessionKey, make: impl FnOnce(u64) -> T) -> Opened<T> {
        self.open_keeping(key, make, |_| false)
    }

    /// Like [`Tabs::open`], and a tab that `busy` names is never the one
    /// closed to make room: the old viewer's `trim_tabs` skipped a tab
    /// with local work, and a live terminal holds a shell. When every
    /// candidate is busy the limit gives way and nothing is closed.
    pub fn open_keeping(
        &mut self,
        key: &SessionKey,
        make: impl FnOnce(u64) -> T,
        busy: impl Fn(&Tab<T>) -> bool,
    ) -> Opened<T> {
        if let Some(index) = self.find(key) {
            self.activate(index);
            return Opened {
                index,
                created: false,
                evicted: None,
            };
        }
        let evicted = if self.tabs.len() >= self.limit {
            self.least_recent(&busy).map(|at| self.remove(at))
        } else {
            None
        };
        self.serial += 1;
        let data = make(self.serial);
        self.tabs.push(Tab {
            key: key.clone(),
            serial: self.serial,
            stamp: 0,
            data,
        });
        let index = self.tabs.len() - 1;
        self.activate(index);
        // a session that is open again is no longer waiting in the stack
        self.closed.retain(|closed| closed != key);
        Opened {
            index,
            created: true,
            evicted,
        }
    }

    /// Makes the tab at `index` the active one.
    pub fn activate(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.clock += 1;
            self.tabs[index].stamp = self.clock;
            self.active = Some(index);
        }
    }

    /// Closes the tab at `index` and remembers its session for
    /// "reopen". When it was the active one, the most recently used of
    /// the rest becomes active.
    pub fn close(&mut self, index: usize) -> Option<Tab<T>> {
        if index >= self.tabs.len() {
            return None;
        }
        Some(self.remove(index))
    }

    /// The session "Reopen Closed Tab" opens: the newest one closed that
    /// is not open. It leaves the stack; `open` it to make the tab.
    pub fn reopen(&mut self) -> Option<SessionKey> {
        while let Some(key) = self.closed.pop_back() {
            if self.find(&key).is_none() {
                return Some(key);
            }
        }
        None
    }

    /// Activates the tab after the active one, wrapping.
    pub fn next(&mut self) {
        self.step(1);
    }

    /// Activates the tab before the active one, wrapping.
    pub fn previous(&mut self) {
        self.step(self.tabs.len().saturating_sub(1));
    }

    /// Activates the tab that Cmd-`n` names (`n` from 1): the nth tab for
    /// 1 to 8, the last tab for 9. Returns whether a tab was activated.
    pub fn activate_nth(&mut self, n: usize) -> bool {
        let index = match n {
            0 => return false,
            9.. => self.tabs.len().checked_sub(1),
            _ => Some(n - 1).filter(|&i| i < self.tabs.len()),
        };
        match index {
            Some(index) => {
                self.activate(index);
                true
            }
            None => false,
        }
    }

    fn step(&mut self, by: usize) {
        if let Some(active) = self.active.filter(|_| self.tabs.len() > 1) {
            self.activate((active + by) % self.tabs.len());
        }
    }

    /// The tab used longest ago, not counting the active one.
    fn least_recent(&self, busy: &impl Fn(&Tab<T>) -> bool) -> Option<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(at, tab)| Some(*at) != self.active && !busy(tab))
            .min_by_key(|(_, tab)| tab.stamp)
            .map(|(at, _)| at)
            .or_else(|| (self.tabs.len() == 1 && !busy(&self.tabs[0])).then_some(0))
    }

    fn remove(&mut self, index: usize) -> Tab<T> {
        let tab = self.tabs.remove(index);
        self.closed.retain(|key| *key != tab.key);
        self.closed.push_back(tab.key.clone());
        while self.closed.len() > REOPEN {
            self.closed.pop_front();
        }
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active == index => self
                .tabs
                .iter()
                .enumerate()
                .max_by_key(|(_, tab)| tab.stamp)
                .map(|(at, _)| at),
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        tab
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> SessionKey {
        SessionKey::new("m", &format!("s{n}"))
    }

    fn opened(count: usize) -> Tabs<usize> {
        let mut tabs = Tabs::default();
        for n in 0..count {
            tabs.open(&key(n), |_| n);
        }
        tabs
    }

    #[test]
    fn opening_activates_and_a_second_open_finds_the_tab() {
        let mut tabs = opened(3);
        assert_eq!(tabs.active(), Some(2));
        let again = tabs.open(&key(0), |_| unreachable!("the tab exists"));
        assert!(!again.created);
        assert_eq!((again.index, tabs.active()), (0, Some(0)));
        assert_eq!(tabs.len(), 3);
    }

    #[test]
    fn the_thirteenth_tab_evicts_the_least_recently_used() {
        let mut tabs = opened(MAX_TABS);
        // touch everything but tab 4, so it is the one used longest ago
        for n in (0..MAX_TABS).filter(|&n| n != 4) {
            tabs.activate(n);
        }
        let result = tabs.open(&key(99), |_| 99);
        assert_eq!(tabs.len(), MAX_TABS);
        assert_eq!(result.evicted.map(|tab| tab.key), Some(key(4)));
        assert!(tabs.find(&key(4)).is_none());
        assert_eq!(tabs.active_tab().map(|tab| tab.key.clone()), Some(key(99)));
        assert_eq!(tabs.reopen(), Some(key(4)));
    }

    #[test]
    fn a_pinned_tab_is_never_the_one_the_limit_closes() {
        let mut tabs = opened(MAX_TABS);
        // tab 0 is the least recently used, and pinned: tab 1 goes
        let result = tabs.open_keeping(&key(99), |_| 99, |tab| tab.key == key(0));
        assert_eq!(result.evicted.map(|tab| tab.key), Some(key(1)));
        assert!(tabs.find(&key(0)).is_some());
        // with every other tab pinned the list grows past the limit
        let mut tabs = opened(MAX_TABS);
        tabs.open_keeping(&key(99), |_| 99, |_| true);
        assert_eq!(tabs.len(), MAX_TABS + 1);
    }

    #[test]
    fn closing_the_active_tab_activates_the_most_recently_used() {
        let mut tabs = opened(4);
        tabs.activate(1);
        tabs.activate(3);
        tabs.close(3);
        assert_eq!(tabs.active_tab().map(|tab| tab.key.clone()), Some(key(1)));
        tabs.close(0);
        assert_eq!(tabs.active_tab().map(|tab| tab.key.clone()), Some(key(1)));
        assert_eq!(tabs.active(), Some(0), "the index follows the tab");
        tabs.close(1);
        tabs.close(0);
        assert_eq!(tabs.active(), None);
        assert!(tabs.close(0).is_none());
    }

    #[test]
    fn reopen_returns_the_newest_closed_tab_that_is_not_open() {
        let mut tabs = opened(4);
        tabs.close(0);
        tabs.close(0);
        assert_eq!(tabs.reopen(), Some(key(1)));
        // an open session never comes back from the stack
        tabs.open(&key(0), |_| 0);
        assert_eq!(tabs.reopen(), None);
        assert_eq!(tabs.reopen(), None);
    }

    #[test]
    fn next_and_previous_wrap_and_numbers_pick_tabs() {
        let mut tabs = opened(3);
        tabs.activate(0);
        tabs.previous();
        assert_eq!(tabs.active(), Some(2));
        tabs.next();
        assert_eq!(tabs.active(), Some(0));
        assert!(tabs.activate_nth(2));
        assert_eq!(tabs.active(), Some(1));
        assert!(tabs.activate_nth(9));
        assert_eq!(tabs.active(), Some(2), "9 is the last tab");
        assert!(!tabs.activate_nth(5), "there is no fifth tab");
        assert!(!tabs.activate_nth(0));
        assert_eq!(tabs.active(), Some(2));
    }

    #[test]
    fn the_stack_of_closed_tabs_is_bounded() {
        let mut tabs = Tabs::new(2);
        for n in 0..(REOPEN + 10) {
            tabs.open(&key(n), |_| n);
        }
        assert_eq!(tabs.closed().count(), REOPEN);
    }
}
