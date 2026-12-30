use std::fmt::Write as _;
use std::{collections::BTreeSet, net::Ipv4Addr};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, calendar, count, fixed, invalid, numbers, strings,
    tables::quantile, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "calculate" "expression", "Work out arithmetic exactly instead of guessing: + - * / % ^ or **, 15% of 200, brackets, sqrt, abs, round, floor, ceil, ln, log, log2, exp, sin, cos, tan, min, max, pi and e.", "expression* s Such as (1024 * 3) / 7", Run::Local(expression)),
    tool!(Read "calculate" "number_base", "Show a number in decimal, hex, octal and binary.", "value* s Such as 255, 0xff, 0o17 or 0b1010", Run::Local(base)),
    tool!(Read "calculate" "date_difference", "Count the time between two dates, with weekdays and working days.", "start* s Date; end* s Date", Run::Local(difference)),
    tool!(Read "calculate" "date_add", "Add or take away time from a date.", "start* s Date; years n Years; months n Months; days n Days; hours n Hours; minutes n Minutes", Run::Local(add)),
    tool!(Read "calculate" "timestamp", "Convert between Unix time and dates.", "value* s Unix seconds or milliseconds, or a date", Run::Local(timestamp)),
    tool!(Read "calculate" "schedule", "Explain a five-field cron line by listing its next runs.", "cron* s Such as 0 9 * * 1-5; start* s Count from this date; offset_minutes n Time zone offset from UTC, default 0; count i Runs, default 5, at most 50", Run::Local(schedule)),
    tool!(Read "calculate" "units", "Convert length, mass, temperature, data, time, speed, area and volume.", "value* n Amount; from* s Unit such as km, lb, GiB or C; to* s Unit", Run::Local(units)),
    tool!(Read "calculate" "statistics", "Summarize numbers: average, median, spread and percentiles.", "values* f Numbers", Run::Local(statistics)),
    tool!(Read "calculate" "compare_versions", "Sort version numbers by semantic version rules.", "versions* l Versions", Run::Local(versions)),
    tool!(Read "calculate" "version_matches", "Tell which versions a range such as ^1.2 or >=2, <3 accepts, by Cargo rules.", "range* s Range; versions* l Versions", Run::Local(matches)),
    tool!(Read "calculate" "contrast", "Check the contrast of two colours against the WCAG levels.", "foreground* s Colour such as #1a1a1a; background* s Colour", Run::Local(contrast)),
    tool!(Read "calculate" "color", "Convert a colour between hex, RGB and HSL and suggest lighter and darker steps.", "value* s Colour such as #3366cc, rgb(51, 102, 204) or hsl(220, 60%, 50%)", Run::Local(color)),
    tool!(Read "calculate" "subnet", "Show the range, mask and size of an IPv4 network and whether an address is inside.", "network* s Such as 10.0.0.0/22; address s Address to test", Run::Local(subnet)),
    tool!(Read "calculate" "file_mode", "Translate Unix file modes between 755 and rwxr-xr-x.", "mode* s Mode in either form", Run::Local(mode)),
    tool!(Read "calculate" "percentage", "Show the change between two numbers and their ratio.", "old* n First number; new* n Second number", Run::Local(percentage)),
];

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<u8> {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        self.text.get(self.at).copied()
    }

    fn take(&mut self, wanted: u8) -> bool {
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    fn sum(&mut self) -> Result<Number, ToolError> {
        self.depth += 1;
        if self.depth > 100 {
            return Err(invalid("too many brackets"));
        }
        let mut value = self.product()?;
        loop {
            if self.take(b'+') {
                let other = self.product()?;
                value = value.with(other, i128::checked_add, |a, b| a + b);
            } else if self.take(b'-') {
                let other = self.product()?;
                value = value.with(other, i128::checked_sub, |a, b| a - b);
            } else {
                self.depth -= 1;
                return Ok(value);
            }
        }
    }

    fn product(&mut self) -> Result<Number, ToolError> {
        let mut value = self.signed()?;
        loop {
            if self.take(b'*') {
                let other = self.signed()?;
                value = value.with(other, i128::checked_mul, |a, b| a * b);
            } else if self.take(b'/') {
                let by = self.divisor()?;
                let exact = |a: i128, b: i128| (a % b == 0).then(|| a / b);
                value = value.with(by, exact, |a, b| a / b);
            } else if self.take(b'%') {
                let by = self.divisor()?;
                value = value.with(by, i128::checked_rem, |a, b| a % b);
            } else {
                return Ok(value);
            }
        }
    }

    fn divisor(&mut self) -> Result<Number, ToolError> {
        let by = self.signed()?;
        if by.real() == 0.0 {
            return Err(invalid("division by zero"));
        }
        Ok(by)
    }

    fn power(&mut self) -> bool {
        self.peek();
        let double = self.text[self.at..].starts_with(b"**");
        self.at += 2 * usize::from(double);
        double || self.take(b'^')
    }

    fn signed(&mut self) -> Result<Number, ToolError> {
        self.depth += 1;
        if self.depth > 100 {
            return Err(invalid("too many signs or brackets"));
        }
        let value = if self.take(b'-') {
            Number::Whole(0).with(self.signed()?, i128::checked_sub, |_, b| -b)
        } else if self.take(b'+') {
            self.signed()?
        } else {
            let value = self.atom()?;
            if self.power() {
                let raise = |a: i128, b: i128| u32::try_from(b).ok().and_then(|b| a.checked_pow(b));
                value.with(self.signed()?, raise, f64::powf)
            } else {
                value
            }
        };
        self.depth -= 1;
        Ok(value)
    }

    fn atom(&mut self) -> Result<Number, ToolError> {
        if self.take(b'(') {
            let value = self.sum()?;
            return if self.take(b')') {
                Ok(value)
            } else {
                Err(invalid("a bracket is not closed"))
            };
        }
        self.peek();
        let start = self.at;
        let rest = &self.text[start..];
        if rest.first().is_some_and(u8::is_ascii_alphabetic) {
            let length = rest
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric())
                .count();
            self.at += length;
            let name = String::from_utf8_lossy(&rest[..length]).to_lowercase();
            return self.named(&name);
        }
        let mut length = rest
            .iter()
            .take_while(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'_'))
            .count();
        if length > 0 && matches!(rest.get(length), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(rest.get(length + 1), Some(b'-' | b'+')));
            let digits = rest[length + 1 + sign..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits > 0 {
                length += 1 + sign + digits;
            }
        }
        self.at += length;
        let text = String::from_utf8_lossy(&rest[..length]).replace('_', "");
        if let Ok(whole) = text.parse() {
            return Ok(Number::Whole(whole));
        }
        text.parse()
            .map(Number::Real)
            .map_err(|_| invalid(format!("expected a number at character {}", start + 1)))
    }

    fn named(&mut self, name: &str) -> Result<Number, ToolError> {
        match name {
            "pi" => return Ok(Number::Real(std::f64::consts::PI)),
            "e" => return Ok(Number::Real(std::f64::consts::E)),
            _ => {}
        }
        if !self.take(b'(') {
            return Err(invalid(format!("{name} is not known")));
        }
        let mut values = vec![self.sum()?];
        while self.take(b',') {
            values.push(self.sum()?);
        }
        if !self.take(b')') {
            return Err(invalid("a bracket is not closed"));
        }
        if let [Number::Whole(value)] = values[..]
            && matches!(name, "abs" | "round" | "floor" | "ceil")
        {
            return Ok(Number::Whole(if name == "abs" {
                value.abs()
            } else {
                value
            }));
        }
        let least = matches!(name, "min" | "max");
        if least && values.iter().all(|value| matches!(value, Number::Whole(_))) {
            let whole = values.iter().filter_map(|value| match value {
                Number::Whole(value) => Some(*value),
                Number::Real(_) => None,
            });
            let picked = if name == "min" {
                whole.min()
            } else {
                whole.max()
            };
            return Ok(Number::Whole(picked.unwrap_or_default()));
        }
        let values: Vec<f64> = values.into_iter().map(Number::real).collect();
        let first = values[0];
        Ok(Number::Real(match (name, values.len()) {
            ("min", _) => values.into_iter().fold(f64::INFINITY, f64::min),
            ("max", _) => values.into_iter().fold(f64::NEG_INFINITY, f64::max),
            ("sqrt", 1) => first.sqrt(),
            ("abs", 1) => first.abs(),
            ("round", 1) => first.round(),
            ("floor", 1) => first.floor(),
            ("ceil", 1) => first.ceil(),
            ("ln", 1) => first.ln(),
            ("log", 1) => first.log10(),
            ("log2", 1) => first.log2(),
            ("exp", 1) => first.exp(),
            ("sin", 1) => first.sin(),
            ("cos", 1) => first.cos(),
            ("tan", 1) => first.tan(),
            _ => {
                return Err(invalid(format!(
                    "{name} is not known with {} values",
                    values.len()
                )));
            }
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Number {
    Whole(i128),
    Real(f64),
}

impl Number {
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn real(self) -> f64 {
        match self {
            Self::Whole(value) => value as f64,
            Self::Real(value) => value,
        }
    }

    fn with(
        self,
        other: Self,
        whole: impl Fn(i128, i128) -> Option<i128>,
        real: impl Fn(f64, f64) -> f64,
    ) -> Self {
        if let (Self::Whole(left), Self::Whole(right)) = (self, other)
            && let Some(value) = whole(left, right)
        {
            return Self::Whole(value);
        }
        Self::Real(real(self.real(), other.real()))
    }
}

pub(super) fn evaluate(text: &str) -> Result<Number, ToolError> {
    let share = fixed(r"(\d+(?:\.\d+)?)\s*%\s*of\b").replace_all(text, "$1/100*");
    let text = share.as_ref();
    let mut parser = Parser {
        text: text.as_bytes(),
        at: 0,
        depth: 0,
    };
    let value = parser.sum()?;
    if parser.peek().is_some() {
        return Err(invalid(format!(
            "unexpected text at character {}",
            parser.at + 1
        )));
    }
    if value.real().is_finite() {
        Ok(value)
    } else {
        Err(invalid("the result is not a finite number"))
    }
}

fn neat(value: f64) -> String {
    let rounded = format!("{value:.10}");
    let text = if rounded.contains('.') {
        rounded.trim_end_matches('0').trim_end_matches('.')
    } else {
        &rounded
    };
    if text == "0" || text == "-0" {
        if value == 0.0 {
            "0".to_owned()
        } else {
            format!("{value:e}")
        }
    } else {
        text.to_owned()
    }
}

fn expression(_: &ToolContext<'_>, args: &Value) -> Outcome {
    Ok(match evaluate(&string_arg(args, "expression")?)? {
        Number::Whole(value) => value.to_string(),
        Number::Real(value) => neat(value),
    })
}

fn base(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "value")?
        .trim()
        .replace('_', "")
        .to_lowercase();
    let (negative, digits) = text
        .strip_prefix('-')
        .map_or((false, text.as_str()), |rest| (true, rest));
    let (radix, digits) = [("0x", 16), ("0o", 8), ("0b", 2)]
        .into_iter()
        .find_map(|(mark, radix)| Some((radix, digits.strip_prefix(mark)?)))
        .unwrap_or((10, digits));
    let value = u128::from_str_radix(digits, radix).map_err(|_| {
        invalid(format!(
            "{text} is not a whole number up to 128 bits; write hex with 0x, octal with 0o and binary with 0b"
        ))
    })?;
    let sign = if negative { "-" } else { "" };
    Ok(format!(
        "decimal {sign}{value}\nhex {sign}0x{value:x}\noctal {sign}0o{value:o}\nbinary {sign}0b{value:b}\n{} bits",
        128 - value.leading_zeros()
    ))
}

fn difference(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let start = calendar::parse(&string_arg(args, "start")?)?;
    let end = calendar::parse(&string_arg(args, "end")?)?;
    let gap = (end - start).abs();
    let (first, last) = (
        start.min(end).div_euclid(calendar::DAY),
        start.max(end).div_euclid(calendar::DAY),
    );
    let whole = (last - first) / 7;
    let extra = (first + whole * 7..last)
        .filter(|day| !calendar::weekday(*day).starts_with('S'))
        .count();
    let working = whole * 5 + i64::try_from(extra).unwrap_or_default();
    Ok(format!(
        "{} days, {} hours, {} minutes, {} seconds{}\n{gap} seconds in total\n{working} working days, Monday to Friday, without holidays\n{} to {}",
        gap / calendar::DAY,
        gap / 3600 % 24,
        gap / 60 % 60,
        gap % 60,
        if end < start {
            " (the end is before the start)"
        } else {
            ""
        },
        calendar::weekday(start.div_euclid(calendar::DAY)),
        calendar::weekday(end.div_euclid(calendar::DAY))
    ))
}

#[allow(clippy::cast_possible_truncation)]
fn whole(args: &Value, key: &str) -> Result<i64, ToolError> {
    match args[key].as_f64() {
        None => Ok(0),
        Some(value) if value.fract() == 0.0 && value.abs() < 1e9 => Ok(value as i64),
        Some(_) => Err(invalid(format!("{key} must be a whole number"))),
    }
}

fn add(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let start = calendar::parse(&string_arg(args, "start")?)?;
    let (year, month, day) = calendar::civil(start.div_euclid(calendar::DAY));
    let months = year * 12 + month - 1 + whole(args, "years")? * 12 + whole(args, "months")?;
    let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    if !(0..=9999).contains(&year) {
        return Err(invalid("the result is outside the years 0 to 9999"));
    }
    let day = day.min(calendar::month_length(year, month));
    let seconds = calendar::days(year, month, day) * calendar::DAY
        + start.rem_euclid(calendar::DAY)
        + whole(args, "days")? * calendar::DAY
        + whole(args, "hours")? * 3600
        + whole(args, "minutes")? * 60;
    Ok(format!(
        "{} UTC, {}",
        calendar::show(seconds),
        calendar::weekday(seconds.div_euclid(calendar::DAY))
    ))
}

fn timestamp(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "value")?;
    if let Ok(number) = text.trim().parse::<i64>() {
        let seconds = match number.unsigned_abs() {
            0..=99_999_999_999 => number,
            100_000_000_000..=99_999_999_999_999 => number.div_euclid(1000),
            100_000_000_000_000..=99_999_999_999_999_999 => number.div_euclid(1_000_000),
            _ => number.div_euclid(1_000_000_000),
        };
        return Ok(format!(
            "{} UTC, {}",
            calendar::show(seconds),
            calendar::weekday(seconds.div_euclid(calendar::DAY))
        ));
    }
    let seconds = calendar::parse(&text)?;
    Ok(format!(
        "{seconds} seconds\n{} milliseconds",
        seconds * 1000
    ))
}

fn cron_field(text: &str, low: i64, high: i64, names: &[&str]) -> Result<BTreeSet<i64>, ToolError> {
    let bad = || {
        invalid(format!(
            "{text} is not a valid cron field from {low} to {high}"
        ))
    };
    let value = |raw: &str| -> Result<i64, ToolError> {
        let raw = raw.to_lowercase();
        if let Some(at) = names.iter().position(|name| *name == raw) {
            return Ok(low + i64::try_from(at).unwrap_or_default());
        }
        raw.parse()
            .ok()
            .filter(|number| (low..=high).contains(number))
            .ok_or_else(bad)
    };
    let mut found = BTreeSet::new();
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (
                range,
                step.parse::<usize>()
                    .ok()
                    .filter(|step| *step > 0)
                    .ok_or_else(bad)?,
            ),
            None => (part, 1),
        };
        let (start, end) = if range == "*" {
            (low, high)
        } else if let Some((start, end)) = range.split_once('-') {
            (value(start)?, value(end)?)
        } else {
            let start = value(range)?;
            (start, if part.contains('/') { high } else { start })
        };
        if start > end {
            return Err(bad());
        }
        found.extend((start..=end).step_by(step));
    }
    Ok(found)
}

fn schedule(_: &ToolContext<'_>, args: &Value) -> Outcome {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let cron = string_arg(args, "cron")?;
    let cron = match cron.trim() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        "@yearly" | "@annually" => "0 0 1 1 *",
        other => other,
    };
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [minute, hour, day, month, weekday] = fields[..] else {
        return Err(invalid(
            "a cron line has five fields: minute, hour, day, month and weekday",
        ));
    };
    let minutes = cron_field(minute, 0, 59, &[])?;
    let hours = cron_field(hour, 0, 23, &[])?;
    let days = cron_field(day, 1, 31, &[])?;
    let months = cron_field(month, 1, 12, &MONTHS)?;
    let weekdays: BTreeSet<i64> = cron_field(weekday, 0, 7, &DAYS)?
        .into_iter()
        .map(|day| day % 7)
        .collect();
    let offset = whole(args, "offset_minutes")? * 60;
    let start = calendar::parse(&string_arg(args, "start")?)? + offset;
    let wanted = count(args, "count", 5)?.clamp(1, 50);
    let mut rows = Vec::new();
    let first = start.div_euclid(calendar::DAY);
    'days: for date in first..first + 366 * 28 {
        let (_, month, day) = calendar::civil(date);
        let of_week = (date + 4).rem_euclid(7);
        let fits = match (fields[2].starts_with('*'), fields[4].starts_with('*')) {
            (false, false) => days.contains(&day) || weekdays.contains(&of_week),
            _ => days.contains(&day) && weekdays.contains(&of_week),
        };
        if !months.contains(&month) || !fits {
            continue;
        }
        for hour in &hours {
            for minute in &minutes {
                let time = date * calendar::DAY + hour * 3600 + minute * 60;
                if time > start {
                    rows.push(format!(
                        "{} {}",
                        &calendar::show(time)[..16],
                        calendar::weekday(date)
                    ));
                    if rows.len() == wanted {
                        break 'days;
                    }
                }
            }
        }
    }
    if rows.is_empty() {
        return Ok("This schedule never runs.".to_owned());
    }
    Ok(rows.join("\n"))
}

fn unit(name: &str) -> Option<(&'static str, f64)> {
    let lower = name.to_lowercase();
    let exact = match name {
        "Mb" => Some(("data", 125_000.0)),
        "Gb" => Some(("data", 125_000_000.0)),
        "Kb" | "kb" => Some(("data", 125.0)),
        _ => None,
    };
    exact.or(match lower.as_str() {
        "mm" => Some(("length", 0.001)),
        "cm" => Some(("length", 0.01)),
        "m" => Some(("length", 1.0)),
        "km" => Some(("length", 1000.0)),
        "in" | "inch" => Some(("length", 0.0254)),
        "ft" => Some(("length", 0.3048)),
        "yd" => Some(("length", 0.9144)),
        "mi" | "mile" => Some(("length", 1609.344)),
        "nmi" => Some(("length", 1852.0)),
        "mg" => Some(("mass", 0.000_001)),
        "g" => Some(("mass", 0.001)),
        "kg" => Some(("mass", 1.0)),
        "t" => Some(("mass", 1000.0)),
        "oz" => Some(("mass", 0.028_349_523_125)),
        "lb" => Some(("mass", 0.453_592_37)),
        "bit" => Some(("data", 0.125)),
        "b" => Some(("data", 1.0)),
        "kb" => Some(("data", 1000.0)),
        "mb" => Some(("data", 1e6)),
        "gb" => Some(("data", 1e9)),
        "tb" => Some(("data", 1e12)),
        "kib" => Some(("data", 1024.0)),
        "mib" => Some(("data", 1_048_576.0)),
        "gib" => Some(("data", 1_073_741_824.0)),
        "tib" => Some(("data", 1_099_511_627_776.0)),
        "ns" => Some(("time", 1e-9)),
        "us" => Some(("time", 1e-6)),
        "ms" => Some(("time", 0.001)),
        "s" | "sec" => Some(("time", 1.0)),
        "min" => Some(("time", 60.0)),
        "h" | "hour" => Some(("time", 3600.0)),
        "day" | "d" => Some(("time", 86_400.0)),
        "week" => Some(("time", 604_800.0)),
        "m/s" => Some(("speed", 1.0)),
        "km/h" | "kph" => Some(("speed", 1.0 / 3.6)),
        "mph" => Some(("speed", 0.447_04)),
        "kn" | "knot" => Some(("speed", 1852.0 / 3600.0)),
        "m2" => Some(("area", 1.0)),
        "km2" => Some(("area", 1e6)),
        "ha" => Some(("area", 10_000.0)),
        "acre" => Some(("area", 4_046.856_422_4)),
        "ft2" => Some(("area", 0.092_903_04)),
        "ml" => Some(("volume", 0.001)),
        "l" => Some(("volume", 1.0)),
        "m3" => Some(("volume", 1000.0)),
        "gal" => Some(("volume", 3.785_411_784)),
        _ => None,
    })
}

fn units(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let value = args["value"]
        .as_f64()
        .ok_or_else(|| invalid("value must be a number"))?;
    let from = string_arg(args, "from")?;
    let to = string_arg(args, "to")?;
    let heat = |name: &str| match name.to_lowercase().trim_start_matches('°') {
        "c" | "celsius" => Some('C'),
        "f" | "fahrenheit" => Some('F'),
        "k" | "kelvin" => Some('K'),
        _ => None,
    };
    if let (Some(from), Some(to)) = (heat(&from), heat(&to)) {
        let celsius = match from {
            'F' => (value - 32.0) / 1.8,
            'K' => value - 273.15,
            _ => value,
        };
        let result = match to {
            'F' => celsius * 1.8 + 32.0,
            'K' => celsius + 273.15,
            _ => celsius,
        };
        return Ok(format!("{} °{from} = {} °{to}", neat(value), neat(result)).replace("°K", "K"));
    }
    let known =
        |name: &str| unit(name).ok_or_else(|| invalid(format!("the unit {name} is not known")));
    let (kind, left) = known(&from)?;
    let (other, right) = known(&to)?;
    if kind != other {
        return Err(invalid(format!(
            "{from} measures {kind} and {to} measures {other}"
        )));
    }
    Ok(format!(
        "{} {from} = {} {to}",
        neat(value),
        neat(value * left / right)
    ))
}

#[allow(clippy::cast_precision_loss)]
fn statistics(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut values = numbers(args, "values")?;
    values.sort_by(f64::total_cmp);
    let total = values.len() as f64;
    let sum: f64 = values.iter().sum();
    let mean = sum / total;
    let squares: f64 = values.iter().map(|value| (value - mean).powi(2)).sum();
    let spread = if values.len() > 1 {
        (squares / (total - 1.0)).sqrt()
    } else {
        0.0
    };
    Ok(format!(
        "count {}\nsum {}\naverage {}\nmedian {}\nstandard deviation {} (sample)\nsmallest {}, largest {}\n25% {}, 75% {}, 90% {}, 95% {}, 99% {}",
        values.len(),
        neat(sum),
        neat(mean),
        neat(quantile(&values, 0.5)),
        neat(spread),
        neat(values[0]),
        neat(values[values.len() - 1]),
        neat(quantile(&values, 0.25)),
        neat(quantile(&values, 0.75)),
        neat(quantile(&values, 0.9)),
        neat(quantile(&values, 0.95)),
        neat(quantile(&values, 0.99))
    ))
}

pub(super) fn version(text: &str) -> Result<semver::Version, ToolError> {
    let plain = text.trim().trim_start_matches(['v', 'V']);
    let split = plain.find(['-', '+']).unwrap_or(plain.len());
    let (numbers, rest) = plain.split_at(split);
    let missing = 2_usize.saturating_sub(numbers.matches('.').count());
    semver::Version::parse(&format!("{numbers}{}{rest}", ".0".repeat(missing)))
        .map_err(|error| invalid(format!("{text}: {error}")))
}

fn versions(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut found = strings(args, "versions")
        .into_iter()
        .map(|text| Ok((version(&text)?, text)))
        .collect::<Result<Vec<_>, ToolError>>()?;
    if found.is_empty() {
        return Err(invalid("versions must name at least one version"));
    }
    found.sort();
    let names: Vec<String> = found.into_iter().map(|(_, text)| text).collect();
    Ok(format!("oldest to newest: {}", names.join(" < ")))
}

fn accepted_range(text: &str) -> Result<semver::VersionReq, ToolError> {
    let text = text.trim();
    let text = if let Some((low, high)) = text.split_once(" - ") {
        format!(">={}, <={}", low.trim(), high.trim())
    } else {
        fixed(r"([\w.*+-])\s+([<>=^~\dv])")
            .replace_all(&fixed(r"([<>=^~])\s+").replace_all(text, "$1"), "$1, $2")
            .into_owned()
    };
    let plain = fixed(r"(^|[<>=^~, ])v(\d)").replace_all(&text, "$1$2");
    let exact = if fixed(r"^\d+\.\d+\.\d+").is_match(&plain) {
        format!("={plain}")
    } else {
        plain.replace(['x', 'X'], "*")
    };
    semver::VersionReq::parse(if exact.is_empty() { "*" } else { &exact })
        .map_err(|error| invalid(format!("{text}: {error}")))
}

fn accepts(ranges: &[semver::VersionReq], version: &semver::Version) -> bool {
    ranges.iter().any(|range| range.matches(version))
}

fn matches(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let ranges = string_arg(args, "range")?
        .split("||")
        .map(accepted_range)
        .collect::<Result<Vec<_>, _>>()?;
    let rows = strings(args, "versions")
        .iter()
        .map(|text| {
            Ok(format!(
                "{text}: {}",
                if accepts(&ranges, &version(text)?) {
                    "accepted"
                } else {
                    "refused"
                }
            ))
        })
        .collect::<Result<Vec<_>, ToolError>>()?;
    Ok(rows.join("\n"))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn channel(value: f64) -> u8 {
    (value * 255.0).round().clamp(0.0, 255.0) as u8
}

fn from_hsl(hue: f64, saturation: f64, light: f64) -> [u8; 3] {
    let reach = saturation * light.min(1.0 - light);
    [0.0, 8.0, 4.0].map(|shift| {
        let step = (shift + hue / 30.0).rem_euclid(12.0);
        channel(light - reach * (step - 3.0).min(9.0 - step).clamp(-1.0, 1.0))
    })
}

fn to_hsl(rgb: [u8; 3]) -> (f64, f64, f64) {
    let [red, green, blue] = rgb.map(|part| f64::from(part) / 255.0);
    let most = red.max(green).max(blue);
    let least = red.min(green).min(blue);
    let light = f64::midpoint(most, least);
    let reach = most - least;
    if reach == 0.0 {
        return (0.0, 0.0, light);
    }
    let saturation = reach / (1.0 - (2.0 * light - 1.0).abs());
    let hue = if rgb[0] >= rgb[1] && rgb[0] >= rgb[2] {
        ((green - blue) / reach).rem_euclid(6.0)
    } else if rgb[1] >= rgb[2] {
        (blue - red) / reach + 2.0
    } else {
        (red - green) / reach + 4.0
    };
    (hue * 60.0, saturation, light)
}

fn rgb(text: &str) -> Result<[u8; 3], ToolError> {
    let bad = || {
        invalid(format!(
            "{text} is not a colour such as #3366cc, rgb(51, 102, 204) or hsl(220, 60%, 50%)"
        ))
    };
    let plain = text.trim().to_lowercase();
    if plain == "white" {
        return Ok([255; 3]);
    }
    if plain == "black" {
        return Ok([0; 3]);
    }
    if plain.starts_with("rgb") || plain.starts_with("hsl") {
        let values: Vec<f64> = fixed(r"-?\d+(\.\d+)?")
            .find_iter(&plain)
            .filter_map(|part| part.as_str().parse().ok())
            .collect();
        let [first, second, third, ..] = values[..] else {
            return Err(bad());
        };
        return Ok(if plain.starts_with("rgb") {
            [first, second, third].map(|part| channel(part / 255.0))
        } else {
            from_hsl(
                first.rem_euclid(360.0),
                (second / 100.0).clamp(0.0, 1.0),
                (third / 100.0).clamp(0.0, 1.0),
            )
        });
    }
    let digits = plain.trim_start_matches('#');
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let full: String = if matches!(digits.len(), 3 | 4) {
        digits.chars().take(3).flat_map(|c| [c, c]).collect()
    } else {
        digits.to_owned()
    };
    if !matches!(full.len(), 6 | 8) {
        return Err(bad());
    }
    let mut found = [0; 3];
    for (index, part) in found.iter_mut().enumerate() {
        *part = u8::from_str_radix(&full[index * 2..index * 2 + 2], 16).map_err(|_| bad())?;
    }
    Ok(found)
}

fn luminance(color: [u8; 3]) -> f64 {
    let [red, green, blue] = color.map(|part| {
        let part = f64::from(part) / 255.0;
        if part <= 0.040_45 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

pub(super) fn ratio(left: [u8; 3], right: [u8; 3]) -> f64 {
    let (left, right) = (luminance(left), luminance(right));
    (left.max(right) + 0.05) / (left.min(right) + 0.05)
}

fn hex(color: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

fn contrast(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let front = rgb(&string_arg(args, "foreground")?)?;
    let back = rgb(&string_arg(args, "background")?)?;
    let found = ratio(front, back);
    let mark = |needed: f64| if found >= needed { "passes" } else { "fails" };
    let mut text = format!(
        "{found:.2}:1\nnormal text AA (4.5) {}, AAA (7) {}\nlarge text and controls AA (3) {}, large text AAA (4.5) {}",
        mark(4.5),
        mark(7.0),
        mark(3.0),
        mark(4.5)
    );
    if found < 4.5 {
        let (hue, saturation, light) = to_hsl(front);
        let steps = (1..=100).map(|step| f64::from(step) / 100.0);
        let better = steps
            .flat_map(|step| [light - step, light + step])
            .filter(|light| (0.0..=1.0).contains(light))
            .map(|light| from_hsl(hue, saturation, light))
            .find(|color| ratio(*color, back) >= 4.5);
        if let Some(better) = better {
            let _ = write!(text, "\nnearest foreground that passes AA: {}", hex(better));
        }
    }
    Ok(text)
}

fn color(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let found = rgb(&string_arg(args, "value")?)?;
    let (hue, saturation, light) = to_hsl(found);
    let steps: Vec<String> = [0.95, 0.85, 0.7, 0.55, 0.45, 0.35, 0.25, 0.15]
        .iter()
        .map(|light| hex(from_hsl(hue, saturation, *light)))
        .collect();
    Ok(format!(
        "hex {}\nrgb({}, {}, {})\nhsl({hue:.0}, {:.0}%, {:.0}%)\nlight to dark: {}",
        hex(found),
        found[0],
        found[1],
        found[2],
        saturation * 100.0,
        light * 100.0,
        steps.join(" ")
    ))
}

fn subnet(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "network")?;
    let (address, bits) = text
        .trim()
        .split_once('/')
        .ok_or_else(|| invalid("write the network such as 10.0.0.0/22"))?;
    let address: Ipv4Addr = address
        .parse()
        .map_err(|_| invalid("only IPv4 networks are supported"))?;
    let bits: u32 = bits
        .parse()
        .ok()
        .filter(|bits| *bits <= 32)
        .ok_or_else(|| invalid("the prefix must be 0 to 32"))?;
    let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
    let first = u32::from(address) & mask;
    let last = first | !mask;
    let total = u64::from(last - first) + 1;
    let hosts = if bits >= 31 { total } else { total - 2 };
    let mut shown = format!(
        "network {}/{bits}\nmask {}\nfirst {}, last {}\n{total} addresses, {hosts} for hosts",
        Ipv4Addr::from(first),
        Ipv4Addr::from(mask),
        Ipv4Addr::from(first),
        Ipv4Addr::from(last)
    );
    if let Some(raw) = optional_string(args, "address")? {
        let one: Ipv4Addr = raw
            .trim()
            .parse()
            .map_err(|_| invalid("address must be IPv4"))?;
        let inside = (first..=last).contains(&u32::from(one));
        let _ = write!(
            shown,
            "\n{one} is {}",
            if inside { "inside" } else { "outside" }
        );
    }
    Ok(shown)
}

fn mode(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "mode")?;
    let text = text.trim();
    let digits = text.trim_start_matches("0o");
    if !digits.is_empty()
        && digits.len() <= 4
        && digits.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
    {
        let value = u32::from_str_radix(digits, 8).map_err(|error| invalid(error.to_string()))?;
        let shown: String = (0..9)
            .rev()
            .map(|bit| {
                if value >> bit & 1 == 1 {
                    ['x', 'w', 'r'][bit % 3]
                } else {
                    '-'
                }
            })
            .collect();
        let extra: Vec<&str> = [(0o4000, "setuid"), (0o2000, "setgid"), (0o1000, "sticky")]
            .iter()
            .filter(|(bit, _)| value & bit != 0)
            .map(|(_, name)| *name)
            .collect();
        return Ok(format!("{shown} {}", extra.join(" ")).trim_end().to_owned());
    }
    let letters: Vec<char> = text
        .chars()
        .rev()
        .take(9)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if letters.len() != 9 || !text.is_ascii() {
        return Err(invalid("write the mode such as 755 or rwxr-xr-x"));
    }
    let mut value = 0;
    for (index, letter) in letters.iter().enumerate() {
        let wanted = ['r', 'w', 'x'][index % 3];
        if *letter != '-' && *letter != wanted {
            return Err(invalid(format!(
                "{letter} is not expected at place {}",
                index + 1
            )));
        }
        value = value << 1 | u32::from(*letter == wanted);
    }
    Ok(format!("{value:03o}"))
}

fn percentage(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let old = args["old"]
        .as_f64()
        .ok_or_else(|| invalid("old must be a number"))?;
    let new = args["new"]
        .as_f64()
        .ok_or_else(|| invalid("new must be a number"))?;
    if old == 0.0 {
        return Err(invalid("a change from zero has no percentage"));
    }
    let change = (new - old) / old.abs() * 100.0;
    Ok(format!(
        "{}{}% change\n{} times the first number\ndifference {}",
        if change > 0.0 { "+" } else { "" },
        neat((change * 1e4).round() / 1e4),
        neat(new / old),
        neat(new - old)
    ))
}
