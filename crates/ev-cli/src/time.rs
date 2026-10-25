//! Times as the person running ev reads them: in their local time zone.
use chrono::{DateTime, Local, SecondsFormat, TimeZone};

pub fn session<T: TimeZone>(time: &DateTime<T>) -> String {
    session_in(time, &Local)
}

fn session_in<T: TimeZone, Z: TimeZone>(time: &DateTime<T>, zone: &Z) -> String
where
    Z::Offset: std::fmt::Display,
{
    time.with_timezone(zone).format("%m-%d %H:%M").to_string()
}

pub fn volume(time: &str) -> String {
    volume_in(time, &Local)
}

fn volume_in<Z: TimeZone>(time: &str, zone: &Z) -> String {
    // retain unrecognized server values rather than failing the entire listing.
    DateTime::parse_from_rfc3339(time).map_or_else(
        |_| time.to_owned(),
        |time| {
            time.with_timezone(zone)
                .to_rfc3339_opts(SecondsFormat::AutoSi, true)
        },
    )
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, FixedOffset};

    use super::{session_in, volume_in};

    #[test]
    fn display_times_convert_offset_and_date() {
        let source = DateTime::parse_from_rfc3339("2026-01-02T02:26:00.123Z").unwrap();
        let zone = FixedOffset::west_opt(4 * 60 * 60).unwrap();
        assert_eq!(session_in(&source, &zone), "01-01 22:26");
        assert_eq!(
            volume_in("2026-01-02T02:26:00.123Z", &zone),
            "2026-01-01T22:26:00.123-04:00"
        );
        let utc = FixedOffset::east_opt(0).unwrap();
        assert_eq!(session_in(&source, &utc), "01-02 02:26");
        assert_eq!(
            volume_in("2026-01-02T02:26:00.123Z", &utc),
            "2026-01-02T02:26:00.123Z"
        );
        assert_eq!(volume_in("unknown", &zone), "unknown");
    }
}
