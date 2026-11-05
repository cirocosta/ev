//! A showcase-only experiment; normal feed colors stay unchanged.

use crate::theme;
use ev_gui::Rgba;
use std::cell::Cell;

thread_local! {
    static SEMANTIC: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct Scope(bool);
impl Drop for Scope {
    fn drop(&mut self) {
        SEMANTIC.with(|active| active.set(self.0));
    }
}

/// install at card construction, including lazily rendered list rows.
pub(crate) fn scope(semantic: bool) -> Scope {
    Scope(SEMANTIC.with(|active| active.replace(semantic)))
}

pub(super) fn target(baseline: Rgba) -> Rgba {
    let color = if SEMANTIC.with(Cell::get) {
        theme::text()
    } else {
        baseline
    };
    #[cfg(test)]
    TARGETS.with(|targets| targets.borrow_mut().push(color));
    color
}

#[cfg(test)]
thread_local! {
    static TARGETS: std::cell::RefCell<Vec<Rgba>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(test)]
pub(crate) fn take_targets() -> Vec<Rgba> {
    TARGETS.with(|targets| std::mem::take(&mut *targets.borrow_mut()))
}

pub(super) fn action(baseline: Rgba) -> Rgba {
    if SEMANTIC.with(Cell::get) {
        theme::muted()
    } else {
        baseline
    }
}

pub(super) fn directory(baseline: Rgba) -> Rgba {
    if SEMANTIC.with(Cell::get) {
        theme::text()
    } else {
        baseline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experiment_restores_baseline_without_changing_outcome_tokens() {
        let baseline = theme::faint();
        let danger = theme::danger();
        let added = theme::added();
        let link = theme::link();
        assert_eq!(target(baseline), baseline);
        {
            let _scope = scope(true);
            assert_eq!(target(baseline), theme::text());
            assert_eq!(directory(baseline), target(baseline));
            assert_eq!(action(danger), theme::muted());
            assert_eq!(
                (theme::danger(), theme::added(), theme::link()),
                (danger, added, link)
            );
        }
        assert_eq!(target(baseline), baseline);
    }
}
