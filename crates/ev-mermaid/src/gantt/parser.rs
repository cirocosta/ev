use super::{Diagram, Task, calendar as c};
use crate::{Error, source::Line};
use std::collections::{HashMap, HashSet};
#[derive(Default)]
struct Config {
    format: String,
    section: String,
    excludes: HashSet<String>,
    includes: HashSet<String>,
    inclusive: bool,
    friday: bool,
    interval: String,
    weekday: usize,
    date_rules: bool,
    named_mask: u8,
}

impl Config {
    fn prepare_exclusions(&mut self) {
        // A validated format always produces numeric date/time fields.
        // Named weekday rules cannot match either date representation.
        if self.excludes.is_empty() {
            return;
        }
        self.date_rules = !self.includes.is_empty()
            || self
                .excludes
                .iter()
                .any(|name| name != "weekends" && !c::NAMES.contains(&name.as_str()));
        let weekend = if self.friday {
            (1 << 5) | (1 << 6)
        } else {
            (1 << 0) | (1 << 6)
        };
        self.named_mask = if self.excludes.contains("weekends") {
            weekend
        } else {
            0
        };
        for (day, name) in c::NAMES.iter().enumerate() {
            if self.excludes.contains(*name) {
                self.named_mask |= 1 << day;
            }
        }
    }
}
struct Raw {
    task: Task,
    start: Option<String>,
    end: String,
    line: usize,
}
pub fn parse(lines: &[Line]) -> Result<Diagram, Error> {
    let mut diagram = Diagram {
        title: String::new(),
        tasks: Vec::new(),
        axis_format: "%Y-%m-%d".into(),
        top_axis: false,
        ticks: Vec::new(),
        marker: None,
        start: 0,
        end: c::DAY,
    };
    let mut cfg = Config {
        format: "YYYY-MM-DD".into(),
        ..Config::default()
    };
    let mut raw = read_tasks(lines, &mut cfg, &mut diagram)?;
    validate(&cfg, &diagram)?;
    cfg.prepare_exclusions();
    schedule(&mut raw, &cfg)?;
    diagram.tasks = raw.into_iter().map(|r| r.task).collect();
    if let Some(start) = diagram.tasks.iter().map(|t| t.start).min() {
        diagram.start = start;
        diagram.end = diagram
            .tasks
            .iter()
            .map(|t| t.end)
            .max()
            .unwrap_or(start)
            .max(start + 1);
    }
    if let Some(marker) = diagram.marker {
        diagram.start = diagram.start.min(marker);
        diagram.end = diagram.end.max(marker + 1);
    }
    diagram.ticks = ticks(&diagram, &cfg)?;
    Ok(diagram)
}
fn read_tasks(lines: &[Line], cfg: &mut Config, diagram: &mut Diagram) -> Result<Vec<Raw>, Error> {
    let mut raw = Vec::new();
    let mut description = false;
    let mut generated = 0;
    for line in lines.iter().skip(1) {
        let text = line.text.split("%%").next().unwrap_or("").trim();
        if description {
            description = !text.contains('}');
            continue;
        }
        if text.starts_with("accDescr {") {
            description = !text.contains('}');
            continue;
        }
        if directive(text, cfg, diagram) {
            validate_directive(text, line.num)?;
            continue;
        }
        if raw.len() >= crate::source::MAX_NODES {
            return Err(Error::limit("Gantt has more than 500 tasks"));
        }
        raw.push(task(text, line.num, cfg, &mut generated)?);
    }
    Ok(raw)
}
fn directive(text: &str, cfg: &mut Config, d: &mut Diagram) -> bool {
    let (key, value) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let value = value.trim();
    match key {
        "title" => d.title = value.into(),
        "dateFormat" => cfg.format = value.into(),
        "section" => cfg.section = value.into(),
        "axisFormat" => d.axis_format = value.into(),
        "topAxis" => d.top_axis = true,
        "inclusiveEndDates" => cfg.inclusive = true,
        "excludes" => tokens(value, &mut cfg.excludes),
        "includes" => tokens(value, &mut cfg.includes),
        "weekend" => cfg.friday = value == "friday",
        "weekday" => cfg.weekday = c::NAMES.iter().position(|n| *n == value).unwrap_or(0),
        "tickInterval" => cfg.interval = value.into(),
        "todayMarker" => d.marker = c::date(value, &cfg.format),
        "" | "click" | "accTitle:" | "accDescr:" => {}
        _ => return false,
    }
    true
}
fn tokens(s: &str, out: &mut HashSet<String>) {
    out.extend(
        s.split([',', ' '])
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase),
    );
}
fn task(text: &str, line: usize, cfg: &Config, generated: &mut usize) -> Result<Raw, Error> {
    let (label, data) = text
        .split_once(':')
        .ok_or_else(|| Error::syntax(line, "expected a task label followed by ':'"))?;
    let mut fields: Vec<_> = data.split(',').map(str::trim).collect();
    let mut t = Task {
        id: String::new(),
        label: label.trim().into(),
        section: cfg.section.clone(),
        start: 0,
        end: 0,
        active: false,
        done: false,
        critical: false,
        milestone: false,
        vertical: false,
    };
    while fields.first().is_some_and(|s| tag(s, &mut t)) {
        fields.remove(0);
    }
    if fields.is_empty() || fields.len() > 3 {
        return Err(Error::syntax(
            line,
            "a task needs [id,] [start,] end or duration",
        ));
    }
    t.id = if fields.len() == 3 {
        fields[0].into()
    } else {
        *generated += 1;
        format!("task{generated}")
    };
    let start = if fields.len() > 1 {
        Some(fields[fields.len() - 2].into())
    } else {
        None
    };
    Ok(Raw {
        task: t,
        start,
        end: fields[fields.len() - 1].into(),
        line,
    })
}
fn tag(s: &str, t: &mut Task) -> bool {
    match s {
        "active" => t.active = true,
        "done" => t.done = true,
        "crit" => t.critical = true,
        "milestone" => t.milestone = true,
        "vert" => t.vertical = true,
        _ => return false,
    }
    true
}
fn schedule(raw: &mut [Raw], cfg: &Config) -> Result<(), Error> {
    let mut ids = HashMap::new();
    for (i, r) in raw.iter().enumerate() {
        if ids.insert(r.task.id.clone(), i).is_some() {
            return Err(Error::syntax(r.line, "duplicate Gantt task id"));
        }
    }
    validate_references(raw, &ids)?;
    let mut ready = vec![false; raw.len()];
    let mut work = 0;
    for _ in 0..raw.len() {
        let progress = schedule_pass(raw, cfg, &ids, &mut ready, &mut work)?;
        if ready.iter().all(|r| *r) {
            return Ok(());
        }
        if !progress {
            return Err(Error::syntax(
                raw[ready.iter().position(|r| !*r).unwrap_or(0)].line,
                "cyclic Gantt dependencies; remove an after/until cycle",
            ));
        }
    }
    Ok(())
}
fn schedule_pass(
    raw: &mut [Raw],
    cfg: &Config,
    ids: &HashMap<String, usize>,
    ready: &mut [bool],
    work: &mut usize,
) -> Result<bool, Error> {
    let mut progress = false;
    for i in 0..raw.len() {
        if ready[i] {
            continue;
        }
        if resolve(i, raw, cfg, ids, ready, work)? {
            ready[i] = true;
            progress = true;
        }
    }
    Ok(progress)
}
fn references(
    s: &str,
    prefix: &str,
    raw: &[Raw],
    ids: &HashMap<String, usize>,
    ready: &[bool],
    latest: bool,
    line: usize,
) -> Result<Option<i64>, Error> {
    let list = s.strip_prefix(prefix).unwrap_or("");
    let mut values = Vec::new();
    for id in list.split_whitespace() {
        let i = *ids
            .get(id)
            .ok_or_else(|| Error::syntax(line, &format!("unknown Gantt task id '{id}'")))?;
        if !ready[i] {
            return Ok(None);
        }
        values.push(if latest {
            raw[i].task.end
        } else {
            raw[i].task.start
        });
    }
    if values.is_empty() {
        return Err(Error::syntax(
            line,
            "dependency requires at least one task id",
        ));
    }
    Ok(if latest {
        values.into_iter().max()
    } else {
        values.into_iter().min()
    })
}
fn resolve(
    i: usize,
    raw: &mut [Raw],
    cfg: &Config,
    ids: &HashMap<String, usize>,
    ready: &[bool],
    work: &mut usize,
) -> Result<bool, Error> {
    let r = &raw[i];
    let start = start_date(i, raw, cfg, ids, ready)?;
    let Some(start) = start else { return Ok(false) };
    let end = if r.end.starts_with("until ") {
        references(&r.end, "until ", raw, ids, ready, false, r.line)?
    } else {
        Some(end_date(start, r, cfg, work)?)
    };
    let Some(end) = end else { return Ok(false) };
    if end < start {
        return Err(Error::syntax(r.line, "task end precedes its start"));
    }
    raw[i].task.start = start;
    raw[i].task.end = c::checked(end)?;
    Ok(true)
}
fn start_date(
    i: usize,
    raw: &[Raw],
    cfg: &Config,
    ids: &HashMap<String, usize>,
    ready: &[bool],
) -> Result<Option<i64>, Error> {
    let r = &raw[i];
    Ok(match r.start.as_deref() {
        Some(s) if s.starts_with("after ") => {
            references(s, "after ", raw, ids, ready, true, r.line)?
        }
        Some(s) => Some(c::date(s, &cfg.format).ok_or_else(|| {
            Error::syntax(r.line, "invalid UTC start date or unsupported dateFormat")
        })?),
        None if i == 0 => {
            return Err(Error::syntax(
                r.line,
                "first task needs an explicit start date; current time is not available",
            ));
        }
        None => ready[i - 1].then_some(raw[i - 1].task.end),
    })
}
fn end_date(start: i64, r: &Raw, cfg: &Config, work: &mut usize) -> Result<i64, Error> {
    if let Some(end) = c::date(&r.end, &cfg.format) {
        return c::checked(end + if cfg.inclusive { c::DAY } else { 0 });
    }
    let mut end = c::duration(start, &r.end).ok_or_else(|| {
        Error::syntax(
            r.line,
            "invalid or excessive Gantt duration; use ms, s, m, h, d, w, M, or y",
        )
    })?;
    if cfg.excludes.is_empty() {
        return Ok(end);
    }
    let mut cursor = start + c::DAY;
    while cursor <= end {
        *work += 1;
        if *work > 100_000 {
            return Err(Error::limit(
                "Gantt calendar exceeds 100_000 day steps; check excludes or shorten durations",
            ));
        }
        if excluded(cursor, cfg) {
            end = c::checked(end + c::DAY)?;
        }
        cursor += c::DAY;
    }
    Ok(end)
}
fn excluded(t: i64, cfg: &Config) -> bool {
    if cfg.date_rules {
        let iso = c::iso(t);
        let formatted = c::formatted(t, &cfg.format).to_lowercase();
        if cfg.includes.contains(&iso) || cfg.includes.contains(&formatted) {
            return false;
        }
        if cfg.excludes.contains(&iso) || cfg.excludes.contains(&formatted) {
            return true;
        }
    }
    cfg.named_mask & (1 << c::weekday(t)) != 0
}
fn ticks(d: &Diagram, cfg: &Config) -> Result<Vec<i64>, Error> {
    let n = cfg.interval.bytes().take_while(u8::is_ascii_digit).count();
    let step = cfg.interval[..n].parse::<i64>().unwrap_or(0);
    let unit = &cfg.interval[n..];
    let scale = match unit {
        "millisecond" => 1,
        "second" => 1000,
        "minute" => 60_000,
        "hour" => 3_600_000,
        "day" => c::DAY,
        "week" => 7 * c::DAY,
        "month" => return month_ticks(d, step),
        _ => 0,
    };
    let delta = step
        .checked_mul(scale)
        .filter(|s| *s > 0)
        .unwrap_or_else(|| ((d.end - d.start) / 8).max(1));
    if (d.end - d.start) / delta > 256 {
        return Err(Error::limit(
            "Gantt tickInterval produces more than 256 ticks",
        ));
    }
    let offset = if unit == "week" {
        (i64::try_from(cfg.weekday).unwrap_or(0) - 4).rem_euclid(7) * c::DAY
    } else {
        0
    };
    let mut t = (d.start - offset)
        .div_euclid(delta)
        .checked_mul(delta)
        .and_then(|t| t.checked_add(offset))
        .ok_or_else(|| Error::limit("Gantt tickInterval overflows the calendar"))?;
    if t < d.start {
        let Some(next) = t.checked_add(delta) else {
            return Ok(Vec::new());
        };
        t = next;
    }
    tick_range(t, d.end, delta)
}
fn tick_range(mut t: i64, end: i64, delta: i64) -> Result<Vec<i64>, Error> {
    let mut out = Vec::new();
    while t <= end {
        if out.len() == 256 {
            return Err(Error::limit(
                "Gantt tickInterval produces more than 256 ticks",
            ));
        }
        out.push(t);
        let Some(next) = t.checked_add(delta) else {
            break;
        };
        t = next;
    }
    Ok(out)
}
fn month_ticks(d: &Diagram, step: i64) -> Result<Vec<i64>, Error> {
    if step <= 0 || step > 120_000 {
        return Err(Error::limit("invalid month tickInterval"));
    }
    let (y, m, _) = c::civil(d.start);
    let mut t = c::days(y, m, 1) * c::DAY;
    let mut out = Vec::new();
    while t <= d.end {
        if t >= d.start {
            out.push(t);
        }
        if out.len() > 256 {
            return Err(Error::limit(
                "Gantt tickInterval produces more than 256 ticks",
            ));
        }
        let Some(next) = c::duration(t, &format!("{step}M")) else {
            break;
        };
        t = next;
    }
    Ok(out)
}

fn validate(cfg: &Config, d: &Diagram) -> Result<(), Error> {
    if cfg.format.len() > 128 || d.axis_format.len() > 128 {
        return Err(Error::limit(
            "Gantt dateFormat and axisFormat must be at most 128 bytes",
        ));
    }
    if !c::validate_format(&cfg.format) {
        return Err(Error::syntax(
            1,
            "unsupported or clock-dependent dateFormat; use a numeric year or a time-only HH:mm format",
        ));
    }
    if cfg.excludes.contains("weekdays") {
        return Err(Error::syntax(
            1,
            "excludes weekdays is not supported; list individual weekday names",
        ));
    }
    let mut chars = d.axis_format.chars();
    while let Some(c) = chars.next() {
        if c == '%' && !chars.next().is_some_and(|c| "YymdeHMSsQaAbB%".contains(c)) {
            return Err(Error::syntax(
                1,
                "unsupported axisFormat directive; use %Y %y %m %d %H %M %S %s %Q %a %A %b %B or %%",
            ));
        }
    }
    Ok(())
}

fn validate_references(raw: &[Raw], ids: &HashMap<String, usize>) -> Result<(), Error> {
    let mut count = 0;
    for task in raw {
        let starts = task.start.as_deref().unwrap_or("").strip_prefix("after ");
        let ends = task.end.strip_prefix("until ");
        for list in starts.into_iter().chain(ends) {
            count += check_ids(list, task.line, ids)?;
        }
    }
    if count > crate::source::MAX_EDGES {
        return Err(Error::limit(
            "Gantt has more than 1000 dependency references",
        ));
    }
    Ok(())
}
fn check_ids(list: &str, line: usize, ids: &HashMap<String, usize>) -> Result<usize, Error> {
    let mut count = 0;
    for id in list.split_whitespace() {
        if !ids.contains_key(id) {
            return Err(Error::syntax(
                line,
                &format!("unknown Gantt task id '{id}'"),
            ));
        }
        count += 1;
    }
    if count == 0 {
        return Err(Error::syntax(
            line,
            "dependency requires at least one task id",
        ));
    }
    Ok(count)
}

fn validate_directive(text: &str, line: usize) -> Result<(), Error> {
    let (key, value) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let value = value.trim();
    let valid = match key {
        "weekday" => c::NAMES.contains(&value),
        "weekend" => matches!(value, "friday" | "saturday"),
        _ => true,
    };
    if !valid {
        return Err(Error::syntax(
            line,
            "invalid weekday/weekend; use an English weekday, or weekend friday/saturday",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent original predicate: keep the string and weekday checks to
    // catch a change in precedence or matching for a compiled rule.
    fn reference_excluded(t: i64, cfg: &Config) -> bool {
        let iso = c::iso(t);
        let formatted = c::formatted(t, &cfg.format).to_lowercase();
        if cfg.includes.contains(&iso) || cfg.includes.contains(&formatted) {
            return false;
        }
        let wd = c::weekday(t);
        let weekend = if cfg.friday {
            wd == 5 || wd == 6
        } else {
            wd == 0 || wd == 6
        };
        cfg.excludes.contains(&iso)
            || cfg.excludes.contains(&formatted)
            || cfg.excludes.contains(c::NAMES[wd])
            || (cfg.excludes.contains("weekends") && weekend)
    }

    #[test]
    fn compiled_calendar_rules_match_original_predicate() {
        let start = c::date("2024-01-01", "YYYY-MM-DD").unwrap() + 12 * 3_600_000;
        for format in [
            "YYYY-MM-DD",
            "DD.MM.YYYY",
            "YYYY-MM-DD[T]HH:mm",
            "HH:mm",
            "x",
            "X",
        ] {
            assert!(c::validate_format(format));
            for mask in 0..=255 {
                for friday in [false, true] {
                    let mut cfg = Config {
                        format: format.into(),
                        friday,
                        ..Config::default()
                    };
                    for (day, name) in c::NAMES
                        .iter()
                        .chain(std::iter::once(&"weekends"))
                        .enumerate()
                    {
                        if mask & (1 << day) != 0 {
                            cfg.excludes.insert((*name).into());
                        }
                    }
                    cfg.prepare_exclusions();
                    assert!(!cfg.date_rules);
                    for offset in 0..7 {
                        let t = start + offset * c::DAY;
                        assert_eq!(excluded(t, &cfg), reference_excluded(t, &cfg));
                    }
                }
            }
            // Date exclusions and includes override named rules using both
            // ISO and custom formatted strings, even if every day is named.
            let mut cfg = Config {
                format: format.into(),
                excludes: c::NAMES.iter().map(|name| (*name).into()).collect(),
                ..Config::default()
            };
            cfg.includes.insert(c::iso(start));
            cfg.includes
                .insert(c::formatted(start + c::DAY, format).to_lowercase());
            cfg.excludes
                .insert(c::formatted(start + 2 * c::DAY, format).to_lowercase());
            cfg.prepare_exclusions();
            assert!(cfg.date_rules);
            for offset in 0..7 {
                let t = start + offset * c::DAY;
                assert_eq!(excluded(t, &cfg), reference_excluded(t, &cfg));
            }
        }
    }

    #[test]
    fn standalone_dates_and_named_rules_do_not_mask_each_other() {
        assert!(!c::validate_format("[monday]"));
        // Monday before the Unix epoch tests Euclidean weekday arithmetic.
        let start = c::date("1969-12-29", "YYYY-MM-DD").unwrap() + 12 * 3_600_000;
        for format in [
            "YYYY-MM-DD",
            "DD.MM.YYYY",
            "YYYY-MM-DD[T]HH:mm",
            "HH:mm",
            "x",
            "X",
        ] {
            for named in [false, true] {
                let mut cfg = Config {
                    format: format.into(),
                    ..Config::default()
                };
                cfg.excludes.insert(c::iso(start + 2 * c::DAY));
                if named {
                    cfg.excludes.insert("monday".into());
                }
                cfg.prepare_exclusions();
                assert!(cfg.date_rules);
                assert_eq!(excluded(start, &cfg), named);
                assert!(!excluded(start + c::DAY, &cfg));
                assert!(excluded(start + 2 * c::DAY, &cfg));
                assert!(!excluded(start + 3 * c::DAY, &cfg));
                for offset in 0..7 {
                    let t = start + offset * c::DAY;
                    assert_eq!(excluded(t, &cfg), reference_excluded(t, &cfg));
                }
            }

            let mut included = Config {
                format: format.into(),
                excludes: ["monday".into()].into_iter().collect(),
                includes: [c::iso(start)].into_iter().collect(),
                ..Config::default()
            };
            included.prepare_exclusions();
            assert!(included.date_rules);
            assert!(!excluded(start, &included));
            assert!(excluded(start + 7 * c::DAY, &included));

            let mut custom = Config {
                format: format.into(),
                ..Config::default()
            };
            custom
                .excludes
                .insert(c::formatted(start + c::DAY, format).to_lowercase());
            custom.prepare_exclusions();
            assert!(custom.date_rules);
            assert!(excluded(start + c::DAY, &custom));
            if format == "HH:mm" {
                assert!(!excluded(start + c::DAY + 3_600_000, &custom));
            } else {
                assert!(!excluded(start, &custom));
            }

            let mut unknown = Config {
                format: format.into(),
                ..Config::default()
            };
            unknown.excludes.insert("unknown".into());
            unknown.excludes.insert("friday".into());
            unknown.prepare_exclusions();
            assert!(unknown.date_rules);
            assert!(!excluded(start, &unknown));
            let boundary = c::date("9999-12-31", "YYYY-MM-DD").unwrap();
            assert_eq!(
                excluded(boundary, &unknown),
                reference_excluded(boundary, &unknown)
            );
        }
    }
}
