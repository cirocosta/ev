//! Screen buckets skip invisible detail with binary searches. Work grows
//! with visible pixels and logarithmic tree/axis lookups, not span count.

use ev_live::{
    Tree,
    timeline::{Axis, Kind, Span},
};

pub(super) const NARROW: f32 = 1.5;

/// Exact source endpoints of one screen bucket. A mixed summary has no
/// semantic kind; its neutral fill must not invent an approval wait.
pub(super) struct Bucket {
    pub from: f64,
    pub to: f64,
    pub first: usize,
    pub end: usize,
    pub kind: Option<Kind>,
}

pub(super) struct Buckets<'a> {
    spans: &'a Tree<Span>,
    axis: &'a Axis,
    to: f64,
    scale: f64,
    now: i64,
    at: usize,
    #[cfg(feature = "probe")]
    pub visits: usize,
    #[cfg(feature = "probe")]
    pub predicates: usize,
}

impl<'a> Buckets<'a> {
    pub fn new(
        spans: &'a Tree<Span>,
        axis: &'a Axis,
        range: (f64, f64),
        width: f64,
        now: i64,
    ) -> Self {
        let first = axis.time_before(range.0);
        #[cfg(feature = "probe")]
        let mut predicates = 0;
        let at = spans.partition_point(|span| {
            #[cfg(feature = "probe")]
            {
                predicates += 1;
            }
            span.end_at(now) < first
        });
        Self {
            spans,
            axis,
            to: range.1,
            scale: width.max(1.0) / (range.1 - range.0).max(f64::MIN_POSITIVE),
            now,
            at,
            #[cfg(feature = "probe")]
            visits: 0,
            #[cfg(feature = "probe")]
            predicates,
        }
    }
}

impl Iterator for Buckets<'_> {
    type Item = Bucket;
    fn next(&mut self) -> Option<Bucket> {
        let span = self.spans.get(self.at)?;
        #[cfg(feature = "probe")]
        {
            self.visits += 1;
        }
        let mut hint = 0;
        let from = self.axis.at(span.start, &mut hint);
        if from > self.to {
            return None;
        }
        let to = self.axis.at(span.end_at(self.now), &mut hint).max(from);
        let first = self.at;
        self.at += 1;
        if (to - from) * self.scale >= f64::from(NARROW) {
            return Some(Bucket {
                from,
                to,
                first,
                end: self.at,
                kind: Some(span.kind),
            });
        }
        let right = from + f64::from(NARROW) / self.scale;
        let limit = self.axis.time_before(right.min(self.to));
        let end = self
            .spans
            .partition_point(|span| {
                #[cfg(feature = "probe")]
                {
                    self.predicates += 1;
                }
                span.end_at(self.now) <= limit
            })
            .max(self.at);
        self.at = end;
        let last = self.spans.get(end - 1)?;
        #[cfg(feature = "probe")]
        {
            self.visits += 1;
        }
        Some(Bucket {
            from,
            to: self.axis.at(last.end_at(self.now), &mut hint).max(from),
            first,
            end,
            kind: (end == first + 1).then_some(span.kind),
        })
    }
}

pub(super) struct Hit {
    pub index: Option<usize>,
    #[cfg(feature = "probe")]
    pub predicates: usize,
}

/// Ordered, nonoverlapping rows need only the neighbors of two binary
/// boundaries, even if thousands of zero-width spans share a timestamp.
pub(super) fn hit(spans: &Tree<Span>, axis: &Axis, at: f64, slack: f64, now: i64) -> Hit {
    let time = axis.time_before(at);
    #[cfg(feature = "probe")]
    let mut predicates = 0;
    let ends = spans.partition_point(|span| {
        #[cfg(feature = "probe")]
        {
            predicates += 1;
        }
        span.end_at(now) < time
    });
    let starts = spans.partition_point(|span| {
        #[cfg(feature = "probe")]
        {
            predicates += 1;
        }
        span.start <= time
    });
    let mut candidates = [
        ends.saturating_sub(1),
        ends,
        starts.saturating_sub(1),
        starts,
    ];
    candidates.sort_unstable();
    let mut best = None;
    let mut previous = None;
    let mut hint = 0;
    for index in candidates {
        if previous == Some(index) {
            continue;
        }
        previous = Some(index);
        let Some(span) = spans.get(index) else {
            continue;
        };
        let (a, b) = (
            axis.at(span.start, &mut hint),
            axis.at(span.end_at(now), &mut hint),
        );
        let distance = (a - at).max(at - b).max(0.0);
        if distance <= slack && best.is_none_or(|(old, _)| distance < old) {
            best = Some((distance, index));
        }
    }
    Hit {
        index: best.map(|(_, index)| index),
        #[cfg(feature = "probe")]
        predicates,
    }
}
