use std::str::FromStr;

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, Local, LocalResult, NaiveDate, NaiveDateTime,
    TimeZone,
};
use chrono_tz::Tz;

enum Zone {
    Named(Tz),
    Fixed(FixedOffset),
    Local,
}

impl Zone {
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("local") || raw.eq_ignore_ascii_case("system")
        {
            return Some(Self::Local);
        }
        if raw.eq_ignore_ascii_case("utc") || raw == "Z" {
            return Some(Self::Fixed(FixedOffset::east_opt(0)?));
        }
        if let Ok(zone) = Tz::from_str(raw) {
            return Some(Self::Named(zone));
        }
        FixedOffset::from_str(raw).ok().map(Self::Fixed)
    }

    fn local_datetime(&self, ms: i64) -> Option<NaiveDateTime> {
        match self {
            Self::Named(zone) => zone
                .timestamp_millis_opt(ms)
                .single()
                .map(|time| time.naive_local()),
            Self::Fixed(zone) => zone
                .timestamp_millis_opt(ms)
                .single()
                .map(|time| time.naive_local()),
            Self::Local => Local
                .timestamp_millis_opt(ms)
                .single()
                .map(|time| time.naive_local()),
        }
    }

    fn from_local_after(&self, local: NaiveDateTime, after_ms: i64) -> Option<i64> {
        fn pick<Tz: TimeZone>(result: LocalResult<DateTime<Tz>>, after_ms: i64) -> Option<i64>
        where
            Tz::Offset: Send + Sync,
        {
            match result {
                LocalResult::Single(value) => {
                    let ms = value.timestamp_millis();
                    (ms > after_ms).then_some(ms)
                }
                LocalResult::Ambiguous(first, second) => {
                    [first.timestamp_millis(), second.timestamp_millis()]
                        .into_iter()
                        .filter(|ms| *ms > after_ms)
                        .min()
                }
                LocalResult::None => None,
            }
        }

        match self {
            Self::Named(zone) => pick(zone.from_local_datetime(&local), after_ms),
            Self::Fixed(zone) => pick(zone.from_local_datetime(&local), after_ms),
            Self::Local => pick(Local.from_local_datetime(&local), after_ms),
        }
    }
}

pub fn parse_time_ms(raw: &str, tz: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M%:z",
        "%Y-%m-%d %H:%M:%S%:z",
        "%Y-%m-%d %H:%M%:z",
    ] {
        if let Ok(value) = DateTime::parse_from_str(raw, format) {
            return Some(value.timestamp_millis());
        }
    }
    if let Ok(value) = DateTime::parse_from_rfc3339(raw) {
        return Some(value.timestamp_millis());
    }
    let naive = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ]
    .into_iter()
    .find_map(|format| NaiveDateTime::parse_from_str(raw, format).ok())?;
    let zone = Zone::parse(tz)?;
    zone.from_local_after(naive, i64::MIN)
}

pub fn parse_every_ms(raw: &str) -> Option<i64> {
    let raw = raw.trim().to_ascii_lowercase();
    let (count, unit) = if let Some((count, unit)) = raw.split_once(char::is_whitespace) {
        (count.trim(), unit.trim())
    } else {
        let split = raw.find(|ch: char| !ch.is_ascii_digit() && ch != '.')?;
        (&raw[..split], &raw[split..])
    };
    let count: f64 = count.parse().ok()?;
    if !count.is_finite() || count <= 0.0 {
        return None;
    }
    let unit = unit.trim().trim_end_matches('s');
    let seconds = match unit {
        "s" | "sec" | "second" => 1.0,
        "m" | "min" | "minute" => 60.0,
        "h" | "hr" | "hour" => 3_600.0,
        "d" | "day" => 86_400.0,
        "w" | "week" => 604_800.0,
        _ => return None,
    };
    let ms = count * seconds * 1_000.0;
    (ms >= 1_000.0 && ms <= i64::MAX as f64).then_some(ms.round() as i64)
}

pub fn next_cron_ms(raw: &str, tz: &str, after_ms: i64) -> Result<i64, String> {
    let spec = CronSpec::parse(raw)?;
    let zone = Zone::parse(tz).ok_or_else(|| format!("unknown timezone: {tz}"))?;
    let start = zone
        .local_datetime(after_ms)
        .ok_or_else(|| "could not resolve the current local time".to_owned())?
        .date();

    for offset in 0..=(366 * 5 + 1) {
        let Some(date) = start.checked_add_signed(Duration::days(offset)) else {
            break;
        };
        if !spec.day_matches(date) {
            continue;
        }
        for hour in (0..24).filter(|hour| spec.hours[*hour as usize]) {
            for minute in (0..60).filter(|minute| spec.minutes[*minute as usize]) {
                let Some(local) = date.and_hms_opt(hour, minute, 0) else {
                    continue;
                };
                if let Some(candidate) = zone.from_local_after(local, after_ms) {
                    return Ok(candidate);
                }
            }
        }
    }
    Err("cron schedule has no occurrence within the next five years".to_owned())
}

struct CronSpec {
    minutes: [bool; 60],
    hours: [bool; 24],
    days: [bool; 32],
    months: [bool; 13],
    weekdays: [bool; 7],
    days_any: bool,
    weekdays_any: bool,
}

impl CronSpec {
    fn parse(raw: &str) -> Result<Self, String> {
        let fields: Vec<&str> = raw.split_whitespace().collect();
        if fields.len() != 5 {
            return Err("cron must have five fields: minute hour day month weekday".to_owned());
        }
        let minutes = parse_field(fields[0], 0, 59, &[], false)?;
        let hours = parse_field(fields[1], 0, 23, &[], false)?;
        let days = parse_field(fields[2], 1, 31, &[], false)?;
        let months = parse_field(
            fields[3],
            1,
            12,
            &[
                ("jan", 1),
                ("feb", 2),
                ("mar", 3),
                ("apr", 4),
                ("may", 5),
                ("jun", 6),
                ("jul", 7),
                ("aug", 8),
                ("sep", 9),
                ("oct", 10),
                ("nov", 11),
                ("dec", 12),
            ],
            false,
        )?;
        let weekdays = parse_field(
            fields[4],
            0,
            7,
            &[
                ("sun", 0),
                ("mon", 1),
                ("tue", 2),
                ("wed", 3),
                ("thu", 4),
                ("fri", 5),
                ("sat", 6),
            ],
            true,
        )?;
        let mut minute_values = [false; 60];
        for value in minutes {
            minute_values[value as usize] = true;
        }
        let mut hour_values = [false; 24];
        for value in hours {
            hour_values[value as usize] = true;
        }
        let mut day_values = [false; 32];
        for value in days {
            day_values[value as usize] = true;
        }
        let mut month_values = [false; 13];
        for value in months {
            month_values[value as usize] = true;
        }
        let mut weekday_values = [false; 7];
        for value in weekdays {
            weekday_values[(value % 7) as usize] = true;
        }
        Ok(Self {
            minutes: minute_values,
            hours: hour_values,
            days: day_values,
            months: month_values,
            weekdays: weekday_values,
            days_any: fields[2] == "*",
            weekdays_any: fields[4] == "*",
        })
    }

    fn day_matches(&self, date: NaiveDate) -> bool {
        if !self.months[date.month() as usize] {
            return false;
        }
        let day = self.days[date.day() as usize];
        let weekday = self.weekdays[date.weekday().num_days_from_sunday() as usize];
        match (self.days_any, self.weekdays_any) {
            (true, true) => true,
            (true, false) => weekday,
            (false, true) => day,
            (false, false) => day || weekday,
        }
    }
}

fn parse_field(
    raw: &str,
    min: u32,
    max: u32,
    aliases: &[(&str, u32)],
    weekday: bool,
) -> Result<Vec<u32>, String> {
    let mut values = Vec::new();
    for part in raw.split(',') {
        if part.is_empty() {
            return Err(format!("invalid cron field: {raw}"));
        }
        let (range, step) = part.split_once('/').map_or((part, 1u32), |(range, step)| {
            (range, step.parse::<u32>().unwrap_or(0))
        });
        if step == 0 {
            return Err(format!("invalid cron step: {part}"));
        }
        let (start, end) = if range == "*" {
            (min, max)
        } else if let Some((start, end)) = range.split_once('-') {
            (parse_value(start, aliases)?, parse_value(end, aliases)?)
        } else {
            let value = parse_value(range, aliases)?;
            (value, if part.contains('/') { max } else { value })
        };
        if start < min || end > max || start > end {
            return Err(format!("cron value out of range: {part}"));
        }
        for value in (start..=end).step_by(step as usize) {
            values.push(if weekday && value == 7 { 0 } else { value });
        }
    }
    values.sort_unstable();
    values.dedup();
    Ok(values)
}

fn parse_value(raw: &str, aliases: &[(&str, u32)]) -> Result<u32, String> {
    let lower = raw.to_ascii_lowercase();
    if let Some((_, value)) = aliases.iter().find(|(name, _)| *name == lower) {
        return Ok(*value);
    }
    raw.parse::<u32>()
        .map_err(|_| format!("invalid cron value: {raw}"))
}

pub fn next_every_ms(interval_ms: i64, after_ms: i64) -> i64 {
    after_ms.saturating_add(interval_ms)
}
