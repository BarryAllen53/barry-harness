use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, calendar, clip, count, existing, fixed, input, invalid,
    limit, read_text, report, tool,
};

const SOURCE: &str =
    "path s Log file; text s Log text instead of a file; limit i Most rows, default 50";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "log_analyze" "patterns", "Group log lines that differ only in numbers, ids and quoted text, most frequent first.", SOURCE, Run::Local(patterns)),
    tool!(Read "log_analyze" "rare", "Show the log patterns that appear only once or twice, where the odd event hides.", SOURCE, Run::Local(rare)),
    tool!(Read "log_analyze" "errors", "Group errors and failures with their first line, last line and count.", SOURCE, Run::Local(errors)),
    tool!(Read "log_analyze" "traces", "Collect stack traces and group identical ones.", SOURCE, Run::Local(traces)),
    tool!(Read "log_analyze" "timeline", "Count lines and errors per minute, hour or day.", "path s Log file; text s Log text instead of a file; every minute|hour|day Step, default hour; limit i Most rows, default 100", Run::Local(timeline)),
    tool!(Read "log_analyze" "gaps", "Find the longest silences between log lines, a sign of hangs.", SOURCE, Run::Local(gaps)),
    tool!(Read "log_analyze" "slowest", "Rank lines by the duration they mention, such as 1250ms or 3.2 s.", SOURCE, Run::Local(slowest)),
    tool!(Read "log_analyze" "compare", "Show the patterns a new log has and an old one has not, and the other way round.", "path* s Old or good log; other* s New or bad log; limit i Most rows, default 50", Run::Local(compare)),
    tool!(Read "log_analyze" "around", "Show lines around each match of a word, merged where they overlap.", "path s Log file; text s Log text instead of a file; find* s Word to look for; lines i Lines on each side, default 5; limit i Most matches, default 20", Run::Local(around)),
];

struct Shaper {
    stamp: regex::Regex,
    quoted: regex::Regex,
    code: regex::Regex,
    number: regex::Regex,
}

impl Shaper {
    fn new() -> Self {
        Self {
            stamp: fixed(
                r"\d{4}-\d\d-\d\d[T ]?(\d\d:\d\d(:\d\d)?([.,]\d+)?(Z|[+-]\d\d:?\d\d)?)?|\b\d\d:\d\d:\d\d([.,]\d+)?",
            ),
            quoted: fixed(r#""[^"]*"|'[^']*'"#),
            code: fixed(
                r"\b(0x)?[0-9a-fA-F]*\d[0-9a-fA-F]*[a-fA-F][0-9a-fA-F-]{4,}\b|\b[0-9a-fA-F]{8}-[0-9a-fA-F-]{27}\b",
            ),
            number: fixed(r"\d+(\.\d+)*"),
        }
    }

    fn shape(&self, line: &str) -> String {
        let line = self.stamp.replace_all(line, "<time>");
        let line = self.quoted.replace_all(&line, "<text>");
        let line = self.code.replace_all(&line, "<id>");
        self.number.replace_all(&line, "<n>").trim().to_owned()
    }
}

struct Group<'a> {
    total: usize,
    first: usize,
    last: usize,
    sample: &'a str,
}

fn grouped<'a>(lines: impl Iterator<Item = (usize, &'a str)>) -> Vec<(String, Group<'a>)> {
    let shaper = Shaper::new();
    let mut groups: BTreeMap<String, Group<'a>> = BTreeMap::new();
    for (index, line) in lines.filter(|(_, line)| !line.trim().is_empty()) {
        groups
            .entry(shaper.shape(line))
            .and_modify(|group| {
                group.total += 1;
                group.last = index;
            })
            .or_insert(Group {
                total: 1,
                first: index,
                last: index,
                sample: line,
            });
    }
    let mut found: Vec<_> = groups.into_iter().collect();
    found.sort_by(|a, b| b.1.total.cmp(&a.1.total).then(a.1.first.cmp(&b.1.first)));
    found
}

fn numbered(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
}

fn described(groups: &[(String, Group<'_>)]) -> Vec<String> {
    groups
        .iter()
        .map(|(_, group)| {
            let place = if group.first == group.last {
                format!("line {}", group.first)
            } else {
                format!("lines {} to {}", group.first, group.last)
            };
            format!("{} times, {place}: {}", group.total, clip(group.sample))
        })
        .collect()
}

fn patterns(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let groups = grouped(numbered(&text));
    Ok(format!(
        "{} lines\n{}",
        text.lines().count(),
        report("patterns", &described(&groups), limit(args, 50)?)
    ))
}

fn rare(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let groups: Vec<_> = grouped(numbered(&text))
        .into_iter()
        .filter(|(_, group)| group.total <= 2)
        .collect();
    Ok(report(
        "rare patterns",
        &described(&groups),
        limit(args, 50)?,
    ))
}

fn trouble() -> regex::Regex {
    fixed(
        r"(?i)\b(error|fatal|critical|panic(ked)?|exception|traceback|failed|failure|segfault|unhandled|refused|timed? ?out)\b|\b[A-Z]\w+(Error|Exception)\b",
    )
}

fn errors(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let pattern = trouble();
    let none = fixed(r"(?i)\b(0|no) (error|failure)s?\b|\b0 failed\b");
    let groups =
        grouped(numbered(&text).filter(|(_, line)| pattern.is_match(line) && !none.is_match(line)));
    Ok(report(
        "kinds of errors",
        &described(&groups),
        limit(args, 50)?,
    ))
}

fn traces(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let frame = fixed(
        r#"^\s+(at |File "|\d+: |from |\.\.\. \d+ more)|^\s*Caused by:|^goroutine \d+|^\s+\S+\.go:\d+"#,
    );
    let lines: Vec<&str> = text.lines().collect();
    let mut groups: BTreeMap<String, (usize, usize, String)> = BTreeMap::new();
    let mut index = 0;
    while index < lines.len() {
        if !frame.is_match(lines[index]) {
            index += 1;
            continue;
        }
        let start = index;
        let mut misses = 0;
        while index < lines.len() && misses < 2 {
            misses = if frame.is_match(lines[index]) {
                0
            } else {
                misses + 1
            };
            index += 1;
        }
        let end = index - misses;
        if end - start < 2 {
            continue;
        }
        let python = lines[start].trim_start().starts_with("File ");
        let title = if python {
            lines.get(end + usize::from(misses == 2)).or(lines.get(end))
        } else {
            start.checked_sub(1).map(|at| &lines[at])
        }
        .copied()
        .unwrap_or_default();
        let body = lines[start..end].join("\n");
        let shown: Vec<&str> = lines[start..end].iter().take(12).copied().collect();
        groups
            .entry(body)
            .and_modify(|group| group.0 += 1)
            .or_insert_with(|| {
                (
                    1,
                    start + 1,
                    format!("{}\n{}", clip(title), shown.join("\n")),
                )
            });
    }
    let mut found: Vec<_> = groups.into_values().collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(total, line, shown)| format!("{total} times, first at line {line}\n{shown}"))
        .collect();
    Ok(report(
        "different stack traces",
        &rows,
        limit(args, 50)?.min(20),
    ))
}

fn stamped(text: &str) -> Vec<(usize, i64, &str)> {
    let stamp = fixed(r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d(:\d\d)?([.,]\d+)?(Z|[+-]\d\d:?\d\d)?");
    numbered(text)
        .filter_map(|(index, line)| {
            let found = stamp.find(line)?;
            Some((index, calendar::parse(found.as_str()).ok()?, line))
        })
        .collect()
}

fn timed(text: &str) -> Result<Vec<(usize, i64, &str)>, crate::guard::ToolError> {
    let found = stamped(text);
    if found.is_empty() {
        return Err(invalid("no line has a time such as 2026-12-29 14:30:05"));
    }
    Ok(found)
}

fn timeline(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let step = match args["every"].as_str().unwrap_or("hour") {
        "minute" => 60,
        "day" => calendar::DAY,
        _ => 3600,
    };
    let pattern = trouble();
    let mut steps: BTreeMap<i64, (usize, usize)> = BTreeMap::new();
    for (_, time, line) in timed(&text)? {
        let entry = steps.entry(time.div_euclid(step) * step).or_default();
        entry.0 += 1;
        entry.1 += usize::from(pattern.is_match(line));
    }
    let rows: Vec<String> = steps
        .into_iter()
        .map(|(time, (lines, errors))| {
            format!(
                "{} {lines} lines, {errors} errors",
                &calendar::show(time)[..16]
            )
        })
        .collect();
    Ok(report("steps", &rows, limit(args, 100)?))
}

fn gaps(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let lines = timed(&text)?;
    let mut found: Vec<(i64, String)> = lines
        .windows(2)
        .filter(|pair| pair[1].1 > pair[0].1)
        .map(|pair| {
            (
                pair[1].1 - pair[0].1,
                format!("after line {}: {}", pair[0].0, clip(pair[0].2)),
            )
        })
        .collect();
    found.sort_by_key(|gap| std::cmp::Reverse(gap.0));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(seconds, place)| format!("{seconds} s {place}"))
        .collect();
    Ok(report(
        "silences, longest first",
        &rows,
        limit(args, 50)?.min(50),
    ))
}

fn slowest(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let duration = fixed(
        r"(?i)(?:^|[^\w.])(\d+(?:\.\d+)?)\s?(ms|milliseconds?|µs|us|s|secs?|seconds?|m|mins?|minutes?)\b",
    );
    let mut found: Vec<(f64, String)> = numbered(&text)
        .filter_map(|(index, line)| {
            let most = duration
                .captures_iter(line)
                .filter_map(|part| {
                    let value: f64 = part[1].parse().ok()?;
                    let unit = part[2].to_lowercase();
                    Some(
                        value
                            * if unit.starts_with("ms") || unit.starts_with("milli") {
                                1.0
                            } else if unit == "µs" || unit == "us" {
                                0.001
                            } else if unit.starts_with('s') {
                                1000.0
                            } else {
                                60_000.0
                            },
                    )
                })
                .fold(f64::NEG_INFINITY, f64::max);
            most.is_finite()
                .then(|| (most, format!("line {index}: {}", clip(line))))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(milliseconds, place)| format!("{milliseconds} ms {place}"))
        .collect();
    Ok(report(
        "lines with a duration, slowest first",
        &rows,
        limit(args, 50)?,
    ))
}

fn compare(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let old = read_text(&existing(context, args, "path")?)?;
    let new = read_text(&existing(context, args, "other")?)?;
    let before = grouped(numbered(&old));
    let after = grouped(numbered(&new));
    let only = |left: Vec<(String, Group<'_>)>, right: &BTreeSet<String>| -> Vec<String> {
        described(
            &left
                .into_iter()
                .filter(|(shape, _)| !right.contains(shape))
                .collect::<Vec<_>>(),
        )
    };
    let old_shapes: BTreeSet<String> = before.iter().map(|group| group.0.clone()).collect();
    let new_shapes: BTreeSet<String> = after.iter().map(|group| group.0.clone()).collect();
    let most = limit(args, 50)?;
    Ok(format!(
        "{}\n\n{}",
        report(
            "patterns only in the second log",
            &only(after, &old_shapes),
            most
        ),
        report(
            "patterns only in the first log",
            &only(before, &new_shapes),
            most
        )
    ))
}

fn around(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let needle = crate::string_arg(args, "find")?.to_lowercase();
    if needle.trim().is_empty() {
        return Err(invalid("find must not be empty"));
    }
    let side = count(args, "lines", 5)?.min(50);
    let lines: Vec<&str> = text.lines().collect();
    let hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.to_lowercase().contains(&needle))
        .map(|(index, _)| index)
        .collect();
    if hits.is_empty() {
        return Ok("No line contains it.".to_owned());
    }
    let most = limit(args, 20)?;
    let mut wanted = BTreeSet::new();
    for hit in hits.iter().take(most) {
        wanted.extend(hit.saturating_sub(side)..=(hit + side).min(lines.len() - 1));
    }
    let mut shown = format!("{} matches, {} shown", hits.len(), hits.len().min(most));
    let mut previous = None;
    for index in wanted {
        if previous.is_some_and(|last| last + 1 != index) {
            shown.push_str("\n…");
        }
        let mark = if hits.binary_search(&index).is_ok() {
            '>'
        } else {
            ' '
        };
        let _ = write!(shown, "\n{mark}{}: {}", index + 1, clip(lines[index]));
        previous = Some(index);
    }
    Ok(shown)
}
