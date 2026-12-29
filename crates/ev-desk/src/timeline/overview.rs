//! Screen buckets skip invisible detail with binary searches. Work grows
//! with visible pixels and logarithmic tree/axis lookups, not span count.

use ev_live::timeline::{Axis, Break, Endpoint, Kind};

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
    spans: &'a [Endpoint],
    axis: &'a Axis,
    to: f64,
    scale: f64,
    now: i64,
    open_to: Option<f64>,
    at: usize,
    #[cfg(feature = "probe")]
    pub visits: usize,
    #[cfg(feature = "probe")]
    pub predicates: usize,
}

impl<'a> Buckets<'a> {
    pub fn new(
        spans: &'a [Endpoint],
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
            open_to: spans
                .last()
                .filter(|span| span.open)
                .map(|span| span.axis_end(axis, now)),
            at,
            #[cfg(feature = "probe")]
            visits: 0,
            #[cfg(feature = "probe")]
            predicates,
        }
    }
}

/// A narrow bucket can only extend forward from the first span.
/// Bracket its end in the remaining row, then search that bracket. Large
/// runs (including equal timestamps) still take logarithmic work.
#[inline(never)] // keep the wide-span return small
fn gallop_end(
    rest: &[Endpoint],
    now: i64,
    limit: i64,
    #[cfg(feature = "probe")] predicates: &mut usize,
) -> usize {
    #[cfg_attr(not(feature = "probe"), allow(unused_mut))]
    let mut eligible = |span: &Endpoint| {
        #[cfg(feature = "probe")]
        {
            *predicates += 1;
        }
        span.end_at(now) <= limit
    };
    let mut lo = 0;
    let mut hi = 1.min(rest.len());
    while hi > lo && eligible(&rest[hi - 1]) {
        lo = hi;
        hi = hi.saturating_mul(2).min(rest.len());
    }
    lo + rest[lo..hi].partition_point(eligible)
}

impl Iterator for Buckets<'_> {
    type Item = Bucket;
    fn next(&mut self) -> Option<Bucket> {
        let span = self.spans.get(self.at)?;
        #[cfg(feature = "probe")]
        {
            self.visits += 1;
        }
        let from = span.from;
        if from > self.to {
            return None;
        }
        let to = if span.open {
            self.open_to.unwrap_or(span.to)
        } else {
            span.to
        };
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
        let end = self.at
            + gallop_end(
                &self.spans[self.at..],
                self.now,
                limit,
                #[cfg(feature = "probe")]
                &mut self.predicates,
            );
        self.at = end;
        let last = self.spans.get(end - 1)?;
        #[cfg(feature = "probe")]
        {
            self.visits += 1;
        }
        Some(Bucket {
            from,
            to: if last.open {
                self.open_to.unwrap_or(last.to)
            } else {
                last.to
            },
            first,
            end,
            kind: (end == first + 1).then_some(span.kind),
        })
    }
}

pub(super) struct Breaks<'a> {
    gaps: &'a [Break],
    to: f64,
    step: f64,
    at: usize,
    #[cfg(feature = "probe")]
    pub predicates: usize,
}

impl<'a> Breaks<'a> {
    pub fn new(gaps: &'a [Break], range: (f64, f64), width: f64) -> Self {
        #[cfg(feature = "probe")]
        let mut predicates = 0;
        let at = gaps.partition_point(|gap| {
            #[cfg(feature = "probe")]
            {
                predicates += 1;
            }
            gap.end < range.0
        });
        Self {
            gaps,
            to: range.1,
            step: f64::from(NARROW) * (range.1 - range.0) / width.max(1.0),
            at,
            #[cfg(feature = "probe")]
            predicates,
        }
    }
}

impl<'a> Iterator for Breaks<'a> {
    type Item = &'a Break;
    fn next(&mut self) -> Option<Self::Item> {
        let gap = self.gaps.get(self.at)?;
        if gap.start > self.to {
            return None;
        }
        self.at += 1;
        if gap.end - gap.start < self.step {
            let right = gap.start + self.step;
            self.at = self
                .gaps
                .partition_point(|gap| {
                    #[cfg(feature = "probe")]
                    {
                        self.predicates += 1;
                    }
                    gap.end <= right
                })
                .max(self.at);
        }
        Some(gap)
    }
}

pub(super) struct Hit {
    pub index: Option<usize>,
    #[cfg(feature = "probe")]
    pub predicates: usize,
}

/// Ordered, nonoverlapping rows need only the neighbors of two binary
/// boundaries, even if thousands of zero-width spans share a timestamp.
pub(super) fn hit(spans: &[Endpoint], axis: &Axis, at: f64, slack: f64, now: i64) -> Hit {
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
    let open_to = spans
        .last()
        .filter(|span| span.open)
        .map(|span| span.axis_end(axis, now));
    for index in candidates {
        if previous == Some(index) {
            continue;
        }
        previous = Some(index);
        let Some(span) = spans.get(index) else {
            continue;
        };
        let (a, b) = (
            span.from,
            if span.open {
                open_to.unwrap_or(span.to)
            } else {
                span.to
            },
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

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tree_oracle;
