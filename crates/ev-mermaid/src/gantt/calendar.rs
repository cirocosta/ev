// calendar values are bounded to years 0001..9999; casts preserve millisecond precision.
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
use crate::Error;
use std::fmt::Write as _;
pub const DAY: i64 = 86_400_000;
const TOKENS: [&str; 13] = [
    "YYYY", "SSS", "YY", "MM", "DD", "HH", "mm", "ss", "M", "D", "H", "m", "s",
];
pub const NAMES: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];
pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yo = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    era * 146_097 + yo * 365 + yo / 4 - yo / 100 + (153 * mp + 2) / 5 + d - 1 - 719_468
}
#[allow(clippy::many_single_char_names)] // conventional civil-calendar arithmetic
pub fn civil(t: i64) -> (i64, i64, i64) {
    let z = t.div_euclid(DAY) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yo = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yo + era * 400;
    let doy = doe - (365 * yo + yo / 4 - yo / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}
pub fn checked(t: i64) -> Result<i64, Error> {
    if !(1..=9999).contains(&civil(t).0) {
        return Err(Error::limit(
            "Gantt dates must be in UTC years 0001 through 9999",
        ));
    }
    Ok(t)
}
pub fn weekday(t: i64) -> usize {
    (t.div_euclid(DAY) + 4).rem_euclid(7) as usize
}

// bracket contents are literals, even when they look like date tokens.
fn literal(format: &str) -> Option<(&str, &str)> {
    let rest = format.strip_prefix('[')?;
    let end = rest.find(']')?;
    Some((&rest[..end], &rest[end + 1..]))
}

pub fn date(input: &str, format: &str) -> Option<i64> {
    if matches!(format, "x" | "X") {
        let n = input.parse::<i64>().ok()?;
        return checked(n.checked_mul(if format == "X" { 1000 } else { 1 })?).ok();
    }
    let mut fields = [1970, 1, 1, 0, 0, 0, 0];
    let mut rest = input;
    let mut fmt = format;
    while !fmt.is_empty() {
        if let Some((text, remaining)) = literal(fmt) {
            rest = rest.strip_prefix(text)?;
            fmt = remaining;
            continue;
        }
        let token = TOKENS.into_iter().find(|t| fmt.starts_with(t));
        if let Some(token) = token {
            rest = read_field(rest, token, &mut fields)?;
            fmt = &fmt[token.len()..];
        } else {
            let c = fmt.chars().next()?;
            rest = rest.strip_prefix(c)?;
            fmt = &fmt[c.len_utf8()..];
        }
    }
    if !rest.is_empty() {
        return None;
    }
    assemble(fields)
}
fn read_field<'a>(input: &'a str, token: &str, fields: &mut [i64; 7]) -> Option<&'a str> {
    let (index, width) = field(token);
    let count = if width == 1 {
        input.bytes().take_while(u8::is_ascii_digit).count().min(2)
    } else {
        width
    };
    let value = input.get(..count)?.parse::<i64>().ok()?;
    fields[index] = if token == "YY" {
        value + if value > 68 { 1900 } else { 2000 }
    } else {
        value
    };
    input.get(count..)
}
fn field(t: &str) -> (usize, usize) {
    let idx = match t.as_bytes()[0] {
        b'Y' => 0,
        b'M' => 1,
        b'D' => 2,
        b'H' => 3,
        b'm' => 4,
        b's' => 5,
        _ => 6,
    };
    (idx, t.len())
}
fn assemble(f: [i64; 7]) -> Option<i64> {
    let [year, month, day, hour, minute, second, ms] = f;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
    {
        return None;
    }
    let t = days(year, month, day) * DAY + hour * 3_600_000 + minute * 60_000 + second * 1000 + ms;
    if civil(t) != (year, month, day) {
        return None;
    }
    checked(t).ok()
}
pub fn duration(start: i64, raw: &str) -> Option<i64> {
    let n = raw
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    let value = raw.get(..n)?.parse::<f64>().ok()?;
    let unit = raw.get(n..)?;
    if matches!(unit, "M" | "y") {
        return months(start, value, unit);
    }
    let scale = match unit {
        "ms" => 1.,
        "s" => 1000.,
        "m" => 60_000.,
        "h" => 3_600_000.,
        "d" => DAY as f64,
        "w" => 7. * DAY as f64,
        _ => return None,
    };
    let amount = match unit {
        "d" => value.round() * scale,
        "w" => (value * 7.).round() * DAY as f64,
        _ => value * scale,
    };
    if !amount.is_finite() || amount > 3_660_000. * DAY as f64 {
        return None;
    }
    checked(start.checked_add(amount.round() as i64)?).ok()
}
fn months(start: i64, value: f64, unit: &str) -> Option<i64> {
    if value.fract() != 0. || value > 120_000. {
        return None;
    }
    let (y, m, d) = civil(start);
    let total = y * 12 + m - 1 + value as i64 * if unit == "y" { 12 } else { 1 };
    let (ny, nm) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    let next = if nm == 12 {
        days(ny + 1, 1, 1)
    } else {
        days(ny, nm + 1, 1)
    };
    let last = next - days(ny, nm, 1);
    checked(days(ny, nm, d.min(last)) * DAY + start.rem_euclid(DAY)).ok()
}
pub fn iso(t: i64) -> String {
    let (y, m, d) = civil(t);
    format!("{y:04}-{m:02}-{d:02}")
}
pub fn axis(t: i64, fmt: &str) -> String {
    let (y, m, d) = civil(t);
    let time = t.rem_euclid(DAY);
    let mut out = String::new();
    let mut chars = fmt.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let code = chars.next().unwrap_or('%');
        let value = match code {
            'Y' => format!("{y:04}"),
            'y' => format!("{:02}", y % 100),
            'm' => format!("{m:02}"),
            'd' | 'e' => format!("{d:02}"),
            'H' => format!("{:02}", time / 3_600_000),
            'M' => format!("{:02}", time / 60_000 % 60),
            'S' => format!("{:02}", time / 1000 % 60),
            's' => (t / 1000).to_string(),
            'Q' => t.to_string(),
            'a' => NAMES[weekday(t)][..3].to_string(),
            'A' => NAMES[weekday(t)].to_string(),
            'b' => MONTHS[usize::try_from(m - 1).unwrap_or(0)][..3].to_string(),
            'B' => MONTHS[usize::try_from(m - 1).unwrap_or(0)].to_string(),
            '%' => "%".into(),
            _ => code.to_string(),
        };
        out.push_str(&value);
    }
    out
}

pub fn formatted(t: i64, mut fmt: &str) -> String {
    if fmt == "x" {
        return t.to_string();
    }
    if fmt == "X" {
        return t.div_euclid(1000).to_string();
    }
    let (year, month, day) = civil(t);
    let time = t.rem_euclid(DAY);
    let fields = [
        year,
        month,
        day,
        time / 3_600_000,
        time / 60_000 % 60,
        time / 1000 % 60,
        time % 1000,
    ];
    let mut out = String::new();
    while !fmt.is_empty() {
        if let Some((text, remaining)) = literal(fmt) {
            out.push_str(text);
            fmt = remaining;
            continue;
        }
        let token = TOKENS.into_iter().find(|t| fmt.starts_with(t));
        if let Some(token) = token {
            let (index, width) = field(token);
            let value = if token == "YY" {
                year % 100
            } else {
                fields[index]
            };
            let _ = write!(out, "{value:0width$}");
            fmt = &fmt[token.len()..];
        } else {
            let ch = fmt.chars().next().unwrap_or(' ');
            out.push(ch);
            fmt = &fmt[ch.len_utf8()..];
        }
    }
    out
}

pub fn validate_format(mut format: &str) -> bool {
    if matches!(format, "x" | "X") {
        return true;
    }
    let mut fields = String::new();
    while !format.is_empty() {
        if let Some((_, remaining)) = literal(format) {
            format = remaining;
            continue;
        }
        let token = TOKENS.into_iter().find(|t| format.starts_with(t));
        if let Some(token) = token {
            fields.push_str(token);
            format = &format[token.len()..];
            continue;
        }
        let ch = format.chars().next().unwrap_or(' ');
        if matches!(ch, '[' | ']') || (ch.is_alphanumeric() && ch != 'T') {
            return false;
        }
        format = &format[ch.len_utf8()..];
    }
    fields.contains('Y') || (!fields.contains(['M', 'D']) && fields.contains('H'))
}

#[cfg(test)]
mod tests {
    use super::{date, formatted};

    #[test]
    fn escaped_literals_round_trip_without_expanding_tokens() {
        for (format, input) in [
            ("YYYY-MM-DD[T]HH:mm", "2024-01-01T12:00"),
            ("YYYY-MM-DD[YYYY]HH:mm", "2024-01-01YYYY12:00"),
            ("YYYY-MM-DD[at]HH:mm", "2024-01-01at12:00"),
        ] {
            let timestamp = date(input, format).unwrap();
            assert_eq!(formatted(timestamp, format), input);
        }
    }
}
