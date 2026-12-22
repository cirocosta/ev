//! Small formatters of the numbers a row shows. They write what the
//! product writes: `0.6s`, `2m 5s`, `2.5k`, `$0.0123`.

/// A duration: `450ms`, `4.2s`, `2m 5s`, `1h 3m`.
pub fn duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1000;
    if secs < 10 {
        return format!("{}.{}s", secs, (ms % 1000) / 100);
    }
    seconds(secs)
}

/// A duration worth a place on a line: below a second it says nothing a
/// reader acts on, and a list of reads would end in a column of `0ms`.
/// The open call still gives it in full.
pub fn notable(ms: u64) -> Option<String> {
    (ms >= 1000).then(|| duration(ms))
}

/// A time that is still running, in whole seconds: `4s`, `2m 5s`.
pub fn seconds(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let (mins, rest) = (secs / 60, secs % 60);
    if mins < 60 {
        return format!("{mins}m {rest}s");
    }
    format!("{}h {}m", mins / 60, mins % 60)
}

/// A token count: `51`, `2.5k`, `1.2M`.
#[allow(clippy::cast_precision_loss)] // a display figure
pub fn tokens(n: i64) -> String {
    let n = n.max(0);
    if n < 1000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

/// A cost in dollars with the precision small costs need.
pub fn cost(usd: f64) -> String {
    if usd >= 1.0 {
        format!("${usd:.2}")
    } else {
        format!("${usd:.4}")
    }
}

/// A size in bytes as the product writes it: `512 B`, `20 KB`, `1.5 MB`.
#[allow(clippy::cast_precision_loss)] // a display figure
pub fn bytes(count: u64) -> String {
    match count {
        ..1024 => format!("{count} B"),
        1024..1_048_576 => format!("{} KB", count / 1024),
        1_048_576..1_073_741_824 => format!("{:.1} MB", count as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", count as f64 / 1_073_741_824.0),
    }
}

/// `n` and its noun in the right number.
pub fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The lines a change added and removed as the product writes them,
/// `+24` and `-3`: a count of zero is not drawn, so its text is empty
/// (`+24`, not `+24 -0`). Every place that shows a change's counts (a
/// file call in the feed, the Changes list and tab) writes them here.
pub fn counts(added: u64, removed: u64) -> (String, String) {
    let one = |sign: char, n: u64| {
        if n == 0 {
            String::new()
        } else {
            format!("{sign}{n}")
        }
    };
    (one('+', added), one('-', removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_the_product() {
        assert_eq!(duration(450), "450ms");
        assert_eq!(duration(4200), "4.2s");
        assert_eq!(duration(12_000), "12s");
        assert_eq!(duration(125_000), "2m 5s");
        assert_eq!(duration(3_780_000), "1h 3m");
    }

    #[test]
    fn tokens_and_costs_are_short() {
        assert_eq!(tokens(51), "51");
        assert_eq!(tokens(2500), "2.5k");
        assert_eq!(tokens(1_250_000), "1.2M");
        assert_eq!(cost(0.0123), "$0.0123");
        assert_eq!(cost(3.456), "$3.46");
        assert_eq!(count(1, "line", "lines"), "1 line");
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(20_480), "20 KB");
        assert_eq!(bytes(1_572_864), "1.5 MB");
    }

    #[test]
    fn a_count_of_zero_is_not_written() {
        assert_eq!(counts(24, 0), ("+24".to_owned(), String::new()));
        assert_eq!(counts(0, 3), (String::new(), "-3".to_owned()));
        assert_eq!(counts(2, 11), ("+2".to_owned(), "-11".to_owned()));
        assert_eq!(counts(0, 0), (String::new(), String::new()));
    }
}
