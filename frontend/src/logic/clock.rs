const MONTHS: [&str; 12] = [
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day {
    pub year: u32,
    pub month: u32,
    pub date: u32,
}

impl Day {
    pub fn from_number(number: i64) -> Self {
        let shifted = number + 719_468;
        let era = shifted.div_euclid(146_097);
        let of_era = shifted.rem_euclid(146_097);
        let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * of_year + 2) / 153;
        let date = of_year - (153 * shifted_month + 2) / 5 + 1;
        let month = if shifted_month < 10 {
            shifted_month + 2
        } else {
            shifted_month - 10
        };
        let year = year_of_era + era * 400 + i64::from(month < 2);
        Self {
            year: u32::try_from(year).unwrap_or(0),
            month: u32::try_from(month).unwrap_or(0),
            date: u32::try_from(date).unwrap_or(0),
        }
    }

    pub fn label(self) -> String {
        let month = usize::try_from(self.month)
            .ok()
            .and_then(|month| MONTHS.get(month))
            .unwrap_or(&"");
        format!("{month} {}, {}", self.date, self.year)
    }
}

pub fn duration_label(secs: u64) -> String {
    let unit = |count: u64, name: &str| {
        if count == 1 {
            format!("1 {name}")
        } else {
            format!("{count} {name}s")
        }
    };
    let (large, small) = match secs {
        0 => return "less than a second".to_owned(),
        1..60 => return unit(secs, "second"),
        60..3_600 => (unit(secs / 60, "minute"), (secs % 60, "second")),
        _ => (unit(secs / 3_600, "hour"), (secs % 3_600 / 60, "minute")),
    };
    if small.0 == 0 {
        large
    } else {
        format!("{large} {}", unit(small.0, small.1))
    }
}

pub fn ago_label(now: i64, at: i64) -> String {
    let secs = now.saturating_sub(at).max(0);
    match secs {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", secs / 60),
        3_600..86_400 => format!("{}h ago", secs / 3_600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

pub fn day_number(at: i64, offset_minutes: i64) -> i64 {
    (at - offset_minutes * 60).div_euclid(86_400)
}

pub fn group_label(today: i64, day: i64) -> &'static str {
    match today - day {
        ..=0 => "Today",
        1 => "Yesterday",
        2..7 => "Last 7 days",
        7..30 => "Last 30 days",
        _ => "Older",
    }
}

pub fn work_label(
    live: bool,
    elapsed_secs: Option<u64>,
    tools: usize,
    files: usize,
) -> Option<String> {
    let count = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{count} {many}")),
    };
    let time = elapsed_secs.map(|secs| {
        let spent = duration_label(secs);
        if live {
            format!("Working for {spent}")
        } else {
            format!("Worked for {spent}")
        }
    });
    let parts: Vec<String> = [
        time,
        count(tools, "tool call", "tool calls"),
        count(files, "file changed", "files changed"),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

#[cfg(test)]
mod tests {
    use super::{Day, ago_label, day_number, duration_label, group_label, work_label};

    #[test]
    fn durations_use_the_two_largest_units() {
        for (secs, label) in [
            (0, "less than a second"),
            (1, "1 second"),
            (59, "59 seconds"),
            (60, "1 minute"),
            (125, "2 minutes 5 seconds"),
            (3_661, "1 hour 1 minute"),
            (7_205, "2 hours"),
        ] {
            assert_eq!(duration_label(secs), label);
        }
    }

    #[test]
    fn the_work_row_names_only_what_happened() {
        assert_eq!(
            work_label(false, Some(125), 14, 1).as_deref(),
            Some("Worked for 2 minutes 5 seconds \u{b7} 14 tool calls \u{b7} 1 file changed")
        );
        assert_eq!(
            work_label(true, Some(3), 0, 0).as_deref(),
            Some("Working for 3 seconds")
        );
        assert_eq!(
            work_label(false, None, 1, 0).as_deref(),
            Some("1 tool call")
        );
        assert_eq!(work_label(false, None, 0, 0), None);
    }

    #[test]
    fn days_are_counted_in_local_time() {
        assert_eq!(day_number(86_400 - 60, 0), 0);
        assert_eq!(day_number(86_400 - 60, -180), 1);
        assert_eq!(day_number(60, 180), -1);
        assert_eq!(Day::from_number(0).label(), "January 1, 1970");
        assert_eq!(Day::from_number(19_782).label(), "February 29, 2024");
        assert_eq!(Day::from_number(20_817).label(), "December 30, 2026");
    }

    #[test]
    fn older_conversations_fall_into_wider_groups() {
        for (age, label) in [
            (0, "Today"),
            (1, "Yesterday"),
            (6, "Last 7 days"),
            (29, "Last 30 days"),
            (30, "Older"),
        ] {
            assert_eq!(group_label(100, 100 - age), label);
        }
        assert_eq!(ago_label(1_000, 2_000), "just now");
        assert_eq!(ago_label(10_000, 10_000 - 7_300), "2h ago");
    }
}
