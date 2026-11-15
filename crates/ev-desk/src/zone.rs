//! The one place that turns an instant into the text of a time of day.
//!
//! A record carries the UTC offset of the machine that wrote it, which
//! says nothing about where the reader is: the product shows the reader's
//! local time, so every time on screen goes through [`local`]. Sidebar
//! ages are durations and have no zone.

use std::fmt::Display;

use chrono::{DateTime, FixedOffset, Local, TimeZone};

/// `time` in `zone`, formatted by the `strftime` pattern `format`.
pub fn text_in<Z>(time: DateTime<FixedOffset>, zone: &Z, format: &str) -> String
where
    Z: TimeZone,
    Z::Offset: Display,
{
    time.with_timezone(zone).format(format).to_string()
}

/// `time` in the reader's local zone, formatted by `format`.
pub fn local(time: DateTime<FixedOffset>, format: &str) -> String {
    text_in(time, &Local, format)
}

/// The instant `millis` after the epoch, in the reader's local zone.
pub fn now(millis: i64) -> DateTime<FixedOffset> {
    DateTime::from_timestamp_millis(millis)
        .unwrap_or_default()
        .with_timezone(&Local)
        .fixed_offset()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(text).expect("a time")
    }

    #[test]
    fn one_instant_reads_the_same_whatever_offset_it_was_recorded_at() {
        // 09:00 at +01:00 and 03:00 at -05:00 are the same instant
        let plus = at("2026-10-18T09:00:00+01:00");
        let minus = at("2026-10-18T03:00:00-05:00");
        assert_eq!(plus, minus);
        let reader = FixedOffset::east_opt(2 * 3600).expect("a zone");
        assert_eq!(text_in(plus, &reader, "%H:%M"), "10:00");
        assert_eq!(text_in(minus, &reader, "%H:%M"), "10:00");
        // the old viewer's reader in -05:00 reads 03:00, not the +01:00 09:00
        let west = FixedOffset::west_opt(5 * 3600).expect("a zone");
        assert_eq!(text_in(plus, &west, "%H:%M"), "03:00");
        assert_eq!(text_in(minus, &west, "%H:%M"), "03:00");
    }

    #[test]
    fn the_date_moves_with_the_zone_too() {
        let late = at("2026-10-18T23:30:00+00:00");
        let east = FixedOffset::east_opt(3600).expect("a zone");
        assert_eq!(text_in(late, &east, "%m-%d %H:%M"), "10-19 00:30");
    }
}
