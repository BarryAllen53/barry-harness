use std::fmt::Write as _;

use serde_json::Value;

use super::{Entry, Outcome, Run, ToolContext, change, existing, invalid, plain_text, tool};
use crate::{guard::ToolError, optional_string, string_arg};

const SHOWN_LINES: usize = 80;

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "git_compare" "conflict_sides", "Show each conflict in a file with its number, our side, their side and the common start when Git wrote it.", "path* s File with conflict markers", Run::Local(sides)),
    tool!(Write "file_change" "resolve_conflict", "Settle conflicts in a file by number: keep our side, their side, both, or give the finished text. The file is not staged.", "path* s File with conflict markers; take* ours|theirs|both|text What to keep; numbers l Conflict numbers, default all when there is no text; text s Finished text when take is text, for one conflict; dry_run b Only show what would change", Run::Local(resolve)),
];

enum Part {
    Plain(String),
    Conflict(Box<Conflict>),
}

#[derive(Default)]
struct Conflict {
    line: usize,
    ours_name: String,
    theirs_name: String,
    ours: String,
    base: Option<String>,
    theirs: String,
    raw: String,
}

fn mark(line: &str, sign: char) -> Option<&str> {
    let line = line.trim_end_matches(['\r', '\n']);
    let rest = line.strip_prefix(&sign.to_string().repeat(7))?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| rest.trim())
}

fn parse(text: &str) -> Result<Vec<Part>, ToolError> {
    enum Side {
        Ours,
        Base,
        Theirs,
    }
    let mut parts = Vec::new();
    let mut plain = String::new();
    let mut open: Option<(Conflict, Side)> = None;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let Some((mut conflict, side)) = open.take() else {
            if let Some(name) = mark(line, '<') {
                parts.push(Part::Plain(std::mem::take(&mut plain)));
                let conflict = Conflict {
                    line: index + 1,
                    ours_name: name.to_owned(),
                    raw: line.to_owned(),
                    ..Conflict::default()
                };
                open = Some((conflict, Side::Ours));
            } else {
                plain.push_str(line);
            }
            continue;
        };
        if mark(line, '<').is_some() {
            return Err(invalid(format!(
                "the conflict at line {} is not closed before the next one",
                conflict.line
            )));
        }
        conflict.raw.push_str(line);
        open = match side {
            Side::Ours if mark(line, '|').is_some() => {
                conflict.base = Some(String::new());
                Some((conflict, Side::Base))
            }
            Side::Ours | Side::Base if mark(line, '=').is_some() => Some((conflict, Side::Theirs)),
            Side::Theirs if mark(line, '>').is_some() => {
                mark(line, '>')
                    .unwrap_or_default()
                    .clone_into(&mut conflict.theirs_name);
                parts.push(Part::Conflict(Box::new(conflict)));
                None
            }
            side => {
                match side {
                    Side::Ours => conflict.ours.push_str(line),
                    Side::Base => conflict.base.get_or_insert_default().push_str(line),
                    Side::Theirs => conflict.theirs.push_str(line),
                }
                Some((conflict, side))
            }
        };
    }
    if let Some((conflict, _)) = open {
        return Err(invalid(format!(
            "the conflict at line {} has no end marker",
            conflict.line
        )));
    }
    parts.push(Part::Plain(plain));
    Ok(parts)
}

fn sides(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let parts = parse(&plain_text(&existing(context, args, "path")?)?)?;
    let mut text = String::new();
    let mut number = 0;
    let show = |text: &mut String, title: &str, body: &str| {
        let lines = body.lines().count();
        let _ = writeln!(text, "{title}, {lines} lines:");
        for line in body.lines().take(SHOWN_LINES) {
            let _ = writeln!(text, "  {line}");
        }
        if lines > SHOWN_LINES {
            let _ = writeln!(text, "  … {} more lines", lines - SHOWN_LINES);
        }
    };
    for part in &parts {
        if let Part::Conflict(conflict) = part {
            number += 1;
            let _ = writeln!(text, "conflict {number} at line {}", conflict.line);
            show(
                &mut text,
                &format!("ours ({})", conflict.ours_name),
                &conflict.ours,
            );
            if let Some(base) = &conflict.base {
                show(&mut text, "common start", base);
            }
            show(
                &mut text,
                &format!("theirs ({})", conflict.theirs_name),
                &conflict.theirs,
            );
            text.push('\n');
        }
    }
    if number == 0 {
        return Ok("There are no conflict markers in this file.".to_owned());
    }
    Ok(text.trim_end().to_owned())
}

fn wanted(args: &Value, total: usize) -> Result<Vec<usize>, ToolError> {
    let Some(items) = args["numbers"].as_array().filter(|items| !items.is_empty()) else {
        return Ok((1..=total).collect());
    };
    items
        .iter()
        .map(|item| {
            item.as_u64()
                .or_else(|| item.as_str()?.trim().parse().ok())
                .and_then(|number| usize::try_from(number).ok())
                .filter(|number| (1..=total).contains(number))
                .ok_or_else(|| {
                    invalid(format!("{item} is not a conflict number from 1 to {total}"))
                })
        })
        .collect()
}

fn resolve(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let take = string_arg(args, "take")?;
    let text = optional_string(args, "text")?;
    if (take == "text") != text.is_some() {
        return Err(invalid("give text only together with take text"));
    }
    let mut left = 0;
    let done = change::change(context, args, |old| {
        let parts = parse(old)?;
        let total = parts
            .iter()
            .filter(|part| matches!(part, Part::Conflict(_)))
            .count();
        if total == 0 {
            return Err(invalid("there are no conflict markers in this file"));
        }
        let numbers = wanted(args, total)?;
        if text.is_some() && numbers.len() != 1 {
            return Err(invalid(
                "a finished text settles one conflict; name its number",
            ));
        }
        left = (1..=total)
            .filter(|number| !numbers.contains(number))
            .count();
        let mut new = String::new();
        let mut number = 0;
        for part in &parts {
            match part {
                Part::Plain(plain) => new.push_str(plain),
                Part::Conflict(conflict) => {
                    number += 1;
                    if !numbers.contains(&number) {
                        new.push_str(&conflict.raw);
                        continue;
                    }
                    match take.as_str() {
                        "ours" => new.push_str(&conflict.ours),
                        "theirs" => new.push_str(&conflict.theirs),
                        "both" => {
                            new.push_str(&conflict.ours);
                            new.push_str(&conflict.theirs);
                        }
                        _ => {
                            let text = text.as_deref().unwrap_or_default();
                            let crlf = conflict.raw.contains("\r\n");
                            let mut plain = text.replace("\r\n", "\n");
                            if !plain.is_empty() && !plain.ends_with('\n') {
                                plain.push('\n');
                            }
                            new.push_str(&if crlf {
                                plain.replace('\n', "\r\n")
                            } else {
                                plain
                            });
                        }
                    }
                }
            }
        }
        Ok(new)
    })?;
    Ok(if left == 0 {
        format!("{done}\nNo conflicts are left. Check the result, then stage the file.")
    } else {
        format!("{done}\n{left} conflicts are left.")
    })
}
