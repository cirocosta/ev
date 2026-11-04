//! ev-gui's own spans in a trace: it marks a window's draw, the present
//! that hands the scene to Metal, and each input event's dispatch with
//! the `profiling` crate, which this build routes to `tracing`. This
//! subscriber passes those spans on to the trace and ignores the rest.
//! Without a trace no subscriber is set, and each span costs a check of
//! a level that is off.

use std::ffi::CStr;
use std::sync::atomic::{AtomicU64, Ordering};

use tracing_core::span::{Attributes, Id, Record};
use tracing_core::{Event, Interest, LevelFilter, Metadata, Subscriber};

/// The ev-gui spans a trace shows, by the name `profiling` gives them,
/// with the names the trace uses.
const SPANS: [(&str, &CStr); 3] = [
    ("draw", c"gui draw"),
    ("present", c"gui present"),
    ("dispatch_event", c"gui event"),
];

/// Whether `target`, a module path, is in the framework crate itself: a
/// prefix check would also take `ev_gui_layout` and its siblings.
fn in_framework(target: &str) -> bool {
    target.split("::").next() == Some("ev_gui")
}

/// The name a trace gives an ev-gui span, for the spans it shows.
fn traced(meta: &Metadata<'_>) -> Option<&'static CStr> {
    if !meta.is_span() || !in_framework(meta.target()) {
        return None;
    }
    SPANS
        .iter()
        .find(|(name, _)| *name == meta.name())
        .map(|(_, traced)| *traced)
}

/// Routes ev-gui's spans to the trace; set once, when tracing is on.
pub fn install() {
    let dispatch = tracing_core::Dispatch::new(Spans {
        next: AtomicU64::new(1),
    });
    if tracing_core::dispatcher::set_global_default(dispatch).is_err() {
        eprintln!("ev-view trace: another tracing subscriber is set; ev-gui spans are left out");
    }
}

struct Spans {
    next: AtomicU64,
}

/// Ids carry the span's index in [`SPANS`] in their low bits.
const INDEX_BITS: u32 = 2;

impl Subscriber for Spans {
    fn register_callsite(&self, meta: &'static Metadata<'static>) -> Interest {
        if traced(meta).is_some() {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        traced(meta).is_some()
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::INFO)
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        let name = traced(span.metadata());
        let index = SPANS
            .iter()
            .position(|(_, traced)| Some(*traced) == name)
            .unwrap_or(0) as u64;
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        Id::from_u64((n << INDEX_BITS) | index)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {}

    fn enter(&self, span: &Id) {
        super::enter_gui(name_of(span));
    }

    fn exit(&self, span: &Id) {
        super::exit_gui(name_of(span));
    }
}

fn name_of(span: &Id) -> &'static CStr {
    let index = span.into_u64() & ((1 << INDEX_BITS) - 1);
    SPANS[usize::try_from(index).unwrap_or(0).min(SPANS.len() - 1)].1
}

#[cfg(test)]
mod tests {
    use super::in_framework;

    #[test]
    fn only_the_framework_crate_is_traced() {
        assert!(in_framework("ev_gui"));
        assert!(in_framework("ev_gui::window"));
        assert!(!in_framework("ev_gui_layout::x"));
        assert!(!in_framework("ev_view::window"));
    }
}
