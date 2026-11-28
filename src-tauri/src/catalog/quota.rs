use bh_antigravity::Quota;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub fn utc_today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / 86_400);
    civil_date(days)
}

fn civil_date(days_since_epoch: u64) -> String {
    let shifted = days_since_epoch + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn reset_moment(time: &str, today: &str) -> Option<String> {
    if !time.ends_with('Z') {
        return None;
    }
    let date = time.get(..10)?;
    let clock = time.get(11..16)?;
    if date == today {
        return Some(format!("{clock} UTC"));
    }
    let month: usize = date.get(5..7)?.parse().ok()?;
    let name = MONTHS.get(month.checked_sub(1)?)?;
    let day: u32 = date.get(8..10)?.parse().ok()?;
    Some(format!("{name} {day}, {clock} UTC"))
}

pub fn quota_label(label: &str, quota: Option<&Quota>, today: &str) -> String {
    let reset = quota
        .and_then(|quota| quota.reset_time.as_deref())
        .and_then(|time| reset_moment(time, today));
    match quota {
        Some(quota) if quota.remaining_fraction <= 0.0 => match reset {
            Some(moment) => format!("{label} (no quota left until {moment})"),
            None => format!("{label} (no quota left)"),
        },
        Some(quota) if quota.remaining_fraction < 1.0 => {
            let percent = (quota.remaining_fraction * 100.0).round().clamp(1.0, 99.0);
            format!("{label} ({percent:.0}% quota left)")
        }
        _ => label.to_owned(),
    }
}
