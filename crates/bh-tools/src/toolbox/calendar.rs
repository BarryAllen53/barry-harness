use super::invalid;
use crate::guard::ToolError;

pub(super) const DAY: i64 = 86_400;

pub(super) fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

pub(super) fn civil(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let part = (5 * of_year + 2) / 153;
    let month = if part < 10 { part + 3 } else { part - 9 };
    (
        year + era * 400 + i64::from(month <= 2),
        month,
        of_year - (153 * part + 2) / 5 + 1,
    )
}

pub(super) fn month_length(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(super) fn show(seconds: i64) -> String {
    let (year, month, day) = civil(seconds.div_euclid(DAY));
    let rest = seconds.rem_euclid(DAY);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

pub(super) fn weekday(days: i64) -> &'static str {
    const NAMES: [&str; 7] = [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ];
    NAMES[usize::try_from(days.rem_euclid(7)).unwrap_or_default()]
}

pub(super) fn parse(text: &str) -> Result<i64, ToolError> {
    let bad = || {
        invalid(format!(
            "{text:?} is not a date such as 2026-12-29, 29.12.2026 or 2026-12-29T14:30:00+03:00"
        ))
    };
    let turned = super::fixed(r"^(\d{1,2})[./](\d{1,2})[./](\d{4})")
        .captures(text.trim())
        .filter(|parts| {
            parts[2].len() <= 2
                && (text.contains('.') || parts[1].parse::<u8>().is_ok_and(|day| day > 12))
        })
        .map(|parts| {
            format!(
                "{}-{:0>2}-{:0>2}{}",
                &parts[3],
                &parts[2],
                &parts[1],
                &text.trim()[parts[0].len()..]
            )
        });
    let text = turned.as_deref().unwrap_or(text).trim();
    if !text.is_ascii() || text.len() < 10 {
        return Err(bad());
    }
    let number = |part: &str, low: i64, high: i64| -> Result<i64, ToolError> {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(bad());
        }
        part.parse()
            .ok()
            .filter(|value| (low..=high).contains(value))
            .ok_or_else(bad)
    };
    let (date, rest) = text.split_at(10);
    let mut parts = date.split('-');
    let mut next = |low, high| number(parts.next().unwrap_or_default(), low, high);
    let (year, month, day) = (next(0, 9999)?, next(1, 12)?, next(1, 31)?);
    if day > month_length(year, month) {
        return Err(bad());
    }
    let mut seconds = days(year, month, day) * DAY;
    if rest.is_empty() {
        return Ok(seconds);
    }
    let rest = rest.strip_prefix(['T', 't', ' ']).ok_or_else(bad)?;
    let (clock, zone) = match rest.find(['Z', 'z', '+', '-']) {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let clock = clock.trim().split(['.', ',']).next().unwrap_or_default();
    let mut parts = clock.split(':');
    seconds += number(parts.next().unwrap_or_default(), 0, 23)? * 3600;
    seconds += number(parts.next().unwrap_or_default(), 0, 59)? * 60;
    seconds += parts.next().map_or(Ok(0), |part| number(part, 0, 60))?;
    if zone.is_empty() || zone.eq_ignore_ascii_case("z") {
        return Ok(seconds);
    }
    let digits: String = zone[1..].chars().filter(|c| *c != ':').collect();
    if digits.len() != 4 && digits.len() != 2 {
        return Err(bad());
    }
    let offset = number(&digits[..2], 0, 23)? * 3600
        + number(
            digits
                .get(2..)
                .filter(|part| !part.is_empty())
                .unwrap_or("0"),
            0,
            59,
        )? * 60;
    Ok(if zone.starts_with('+') {
        seconds - offset
    } else {
        seconds + offset
    })
}
