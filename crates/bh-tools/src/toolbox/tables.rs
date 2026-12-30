use std::fmt::Write as _;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap},
};

use serde_json::{Map, Value, json};

use super::{
    Entry, Outcome, Run, ToolContext, clip, count, existing, extension, failed, input, invalid,
    limit, read_text, report, strings, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "data_table" "profile", "Describe a CSV, TSV or JSONL table: rows, columns, types, empty cells, distinct values, range and samples.", "path s Table file; text s Table text instead of a file", Run::Local(profile)),
    tool!(Read "data_table" "query", "Filter, sort and pick columns of a table without loading it into the chat.", "path s Table file; text s Table text instead of a file; columns l Columns to show, default all; where l Conditions such as age >= 30, name ~ ann or city != Rome, all must hold; sort s Column, with a minus in front for descending; offset i Rows to skip; limit i Most rows, default 50", Run::Local(query)),
    tool!(Read "data_table" "group", "Group rows and count, sum, average, smallest and largest.", "path s Table file; text s Table text instead of a file; by* l Columns to group by; value s Number column to total; where l Conditions such as year = 2026; limit i Most rows, default 50", Run::Local(group)),
    tool!(Read "data_table" "join", "Join two tables on a column and report rows without a partner.", "path* s First table; other* s Second table; on* s Column in both tables, or first=second; columns l Columns to show, default all; limit i Most rows, default 50", Run::Local(join)),
    tool!(Read "data_table" "check", "Find broken rows, repeated keys, stray spaces, mixed types and empty cells in a table.", "path s Table file; text s Table text instead of a file; key s Column that must be unique; limit i Most rows, default 50", Run::Local(check)),
    tool!(Read "data_table" "convert", "Convert between CSV, TSV, JSON, JSONL and Markdown tables and return the text.", "path s Table file; text s Table text instead of a file; format* csv|tsv|json|jsonl|markdown Output format; limit i Most rows, default 500", Run::Local(convert)),
    tool!(Read "data_table" "compare", "Compare two versions of a table by key: added, removed and changed rows.", "path* s Old table; other* s New table; key* s Column that identifies a row; limit i Most rows, default 50", Run::Local(compare)),
    tool!(Read "data_table" "outliers", "Find unusual numbers in a column with the interquartile range.", "path s Table file; text s Table text instead of a file; column* s Number column; limit i Most rows, default 50", Run::Local(outliers)),
];

struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn separator(text: &str) -> char {
    [';', '\t', '|', ',']
        .into_iter()
        .map(|mark| {
            let widths: Vec<usize> = records(&head(text), mark)
                .unwrap_or_default()
                .iter()
                .map(Vec::len)
                .collect();
            let first = widths.first().copied().unwrap_or_default();
            let same = widths.iter().filter(|width| **width == first).count();
            (first > 1, same, first, mark)
        })
        .rev()
        .max_by_key(|(several, same, first, _)| (*several, *same, *first))
        .filter(|(several, ..)| *several)
        .map_or(',', |(.., mark)| mark)
}

fn head(text: &str) -> String {
    let mut head = String::new();
    let mut quoted = false;
    let mut lines = 0;
    for letter in text.chars().take(64 * 1024) {
        quoted ^= letter == '"';
        head.push(letter);
        if letter == '\n' && !quoted {
            lines += 1;
            if lines == 6 {
                break;
            }
        }
    }
    if quoted {
        text.lines().take(1).collect()
    } else {
        head
    }
}

fn records(text: &str, mark: char) -> Result<Vec<Vec<String>>, ToolError> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut inside = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if inside {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cell.push('"');
                } else {
                    inside = false;
                }
            } else {
                cell.push(c);
            }
        } else if c == '"' && cell.is_empty() {
            inside = true;
        } else if c == mark {
            row.push(std::mem::take(&mut cell));
        } else if c == '\n' {
            if cell.ends_with('\r') {
                cell.pop();
            }
            row.push(std::mem::take(&mut cell));
            if row.len() > 1 || !row[0].is_empty() {
                rows.push(std::mem::take(&mut row));
            }
            row.clear();
        } else {
            cell.push(c);
        }
    }
    if inside {
        return Err(invalid(format!(
            "a quoted cell that starts after row {} never ends",
            rows.len()
        )));
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    Ok(rows)
}

fn parse(text: &str, kind: &str) -> Result<Table, ToolError> {
    let text = text.trim_start_matches('\u{feff}');
    let first = text.trim_start();
    if matches!(kind, "json" | "jsonl" | "ndjson") || first.starts_with(['{', '[']) {
        let items: Vec<Value> = if first.starts_with('[') {
            serde_json::from_str(text).map_err(|error| invalid(error.to_string()))?
        } else {
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()
                .map_err(|error| invalid(error.to_string()))?
        };
        let mut columns: Vec<String> = Vec::new();
        for item in &items {
            for key in item.as_object().into_iter().flat_map(Map::keys) {
                if !columns.contains(key) {
                    columns.push(key.clone());
                }
            }
        }
        let rows = items
            .iter()
            .map(|item| {
                columns
                    .iter()
                    .map(|column| match &item[column.as_str()] {
                        Value::Null => String::new(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect()
            })
            .collect();
        return Ok(Table { columns, rows });
    }
    let mark = if kind == "tsv" { '\t' } else { separator(text) };
    let mut rows = records(text, mark)?;
    if rows.is_empty() {
        return Err(invalid("the table is empty"));
    }
    let columns = rows
        .remove(0)
        .into_iter()
        .map(|name| name.trim().to_owned())
        .collect();
    Ok(Table { columns, rows })
}

pub(super) fn rows(text: &str, kind: &str) -> Result<Vec<Vec<String>>, ToolError> {
    let table = parse(text, kind)?;
    Ok(std::iter::once(table.columns).chain(table.rows).collect())
}

fn load(context: &ToolContext<'_>, args: &Value, key: &str) -> Result<Table, ToolError> {
    let path = existing(context, args, key)?;
    parse(&read_text(&path)?, &extension(&path))
}

fn source(context: &ToolContext<'_>, args: &Value) -> Result<Table, ToolError> {
    if args["path"].is_string() && args["text"].is_null() {
        load(context, args, "path")
    } else {
        parse(&input(context, args)?, "")
    }
}

impl Table {
    fn column(&self, name: &str) -> Result<usize, ToolError> {
        self.columns
            .iter()
            .position(|column| column == name)
            .or_else(|| {
                self.columns
                    .iter()
                    .position(|column| crate::finder::fold(column) == crate::finder::fold(name))
            })
            .ok_or_else(|| {
                invalid(format!(
                    "there is no column {name}; the columns are {}",
                    self.columns.join(", ")
                ))
            })
    }

    fn picked(&self, args: &Value) -> Result<Vec<usize>, ToolError> {
        let names = strings(args, "columns");
        if names.is_empty() {
            return Ok((0..self.columns.len()).collect());
        }
        names.iter().map(|name| self.column(name)).collect()
    }
}

fn cell(row: &[String], index: usize) -> &str {
    row.get(index).map_or("", |cell| cell.trim())
}

fn number(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn order(left: &str, right: &str) -> Ordering {
    match (number(left), number(right)) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => left.to_lowercase().cmp(&right.to_lowercase()),
    }
}

type Condition = (usize, &'static str, String);

fn conditions(table: &Table, args: &Value) -> Result<Vec<Condition>, ToolError> {
    strings(args, "where")
        .iter()
        .map(|text| {
            let (at, sign) = ["!=", ">=", "<=", "=", ">", "<", "~"]
                .into_iter()
                .filter_map(|sign| text.find(sign).map(|at| (at, sign)))
                .min_by_key(|(at, sign)| (*at, std::cmp::Reverse(sign.len())))
                .ok_or_else(|| invalid(format!("{text} needs one of = != > < >= <= ~")))?;
            let value = text[at + sign.len()..]
                .trim()
                .trim_matches(['"', '\''])
                .to_owned();
            Ok((table.column(text[..at].trim())?, sign, value))
        })
        .collect()
}

fn holds(row: &[String], conditions: &[Condition]) -> bool {
    conditions.iter().all(|(column, sign, value)| {
        let found = cell(row, *column);
        let order = order(found, value);
        match *sign {
            "=" => order == Ordering::Equal,
            "!=" => order != Ordering::Equal,
            "~" => found.to_lowercase().contains(&value.to_lowercase()),
            _ if found.is_empty() => false,
            ">" => order == Ordering::Greater,
            "<" => order == Ordering::Less,
            ">=" => order != Ordering::Less,
            _ => order != Ordering::Greater,
        }
    })
}

fn shown(names: &[&str], rows: &[Vec<String>], total: usize) -> String {
    let mut text = format!("{total} rows\n{}", names.join(" | "));
    for row in rows {
        text.push('\n');
        text.push_str(
            &row.iter()
                .map(|cell| clip(cell))
                .collect::<Vec<_>>()
                .join(" | "),
        );
    }
    if total > rows.len() {
        let _ = write!(
            text,
            "\n… {} rows shown; use limit and offset for more",
            rows.len()
        );
    }
    text
}

#[allow(clippy::cast_precision_loss)]
fn profile(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let table = source(context, args)?;
    let mut rows = Vec::new();
    for (index, name) in table.columns.iter().enumerate() {
        super::check(context)?;
        let filled: Vec<&str> = table
            .rows
            .iter()
            .map(|row| cell(row, index))
            .filter(|cell| !cell.is_empty())
            .collect();
        let distinct: BTreeSet<&str> = filled.iter().copied().collect();
        let values: Vec<f64> = filled.iter().filter_map(|cell| number(cell)).collect();
        let kind = if filled.is_empty() {
            "empty".to_owned()
        } else if values.len() == filled.len() {
            let least = values.iter().copied().fold(f64::INFINITY, f64::min);
            let most = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let mean = values.iter().sum::<f64>() / values.len() as f64;
            format!("number from {least} to {most}, average {mean:.4}")
        } else if filled
            .iter()
            .all(|cell| super::calendar::parse(cell).is_ok())
        {
            format!(
                "date from {} to {}",
                distinct.first().unwrap_or(&""),
                distinct.last().unwrap_or(&"")
            )
        } else if values.is_empty() {
            "text".to_owned()
        } else {
            format!("text and {} numbers", values.len())
        };
        let samples: Vec<String> = distinct.iter().take(4).map(|cell| clip(cell)).collect();
        rows.push(format!(
            "{name}: {kind}; {} empty, {} different; such as {}",
            table.rows.len() - filled.len(),
            distinct.len(),
            samples.join(", ")
        ));
    }
    Ok(format!(
        "{} rows\n{}",
        table.rows.len(),
        report("columns", &rows, 500)
    ))
}

fn query(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let table = source(context, args)?;
    let wanted = conditions(&table, args)?;
    let picked = table.picked(args)?;
    let mut rows: Vec<&Vec<String>> = table
        .rows
        .iter()
        .filter(|row| holds(row, &wanted))
        .collect();
    if let Some(sort) = optional_string(args, "sort")? {
        let column = table.column(sort.trim_start_matches('-'))?;
        rows.sort_by(|a, b| order(cell(a, column), cell(b, column)));
        if sort.starts_with('-') {
            rows.reverse();
        }
    }
    let total = rows.len();
    let names: Vec<&str> = picked
        .iter()
        .map(|index| table.columns[*index].as_str())
        .collect();
    let page: Vec<Vec<String>> = rows
        .into_iter()
        .skip(count(args, "offset", 0)?)
        .take(limit(args, 50)?)
        .map(|row| {
            picked
                .iter()
                .map(|index| cell(row, *index).to_owned())
                .collect()
        })
        .collect();
    Ok(shown(&names, &page, total))
}

#[allow(clippy::cast_precision_loss)]
fn group(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let table = source(context, args)?;
    let wanted = conditions(&table, args)?;
    let by = strings(args, "by")
        .iter()
        .map(|name| table.column(name))
        .collect::<Result<Vec<_>, _>>()?;
    let value = optional_string(args, "value")?
        .map(|name| table.column(&name))
        .transpose()?;
    let mut skipped = Vec::new();
    let mut groups: BTreeMap<Vec<&str>, (usize, Vec<f64>)> = BTreeMap::new();
    for row in table.rows.iter().filter(|row| holds(row, &wanted)) {
        let entry = groups
            .entry(by.iter().map(|index| cell(row, *index)).collect())
            .or_default();
        entry.0 += 1;
        entry
            .1
            .extend(value.and_then(|index| number(cell(row, index))));
        skipped.extend(
            value
                .map(|index| cell(row, index))
                .filter(|text| !text.is_empty() && number(text).is_none()),
        );
    }
    let mut found: Vec<_> = groups.into_iter().collect();
    found.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(key, (total, values))| {
            let mut text = format!("{}: {total} rows", key.join(" | "));
            if !values.is_empty() {
                let sum: f64 = values.iter().sum();
                let least = values.iter().copied().fold(f64::INFINITY, f64::min);
                let most = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let _ = write!(
                    text,
                    ", sum {sum:.4}, average {:.4}, smallest {least}, largest {most}",
                    sum / values.len() as f64
                );
            }
            text
        })
        .collect();
    let mut text = report("groups", &rows, limit(args, 50)?);
    if let Some(first) = skipped.first() {
        let _ = write!(
            text,
            "\n{} values are not numbers and are left out of the sums, such as {first}",
            skipped.len()
        );
    }
    Ok(text)
}

fn join(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let left = load(context, args, "path")?;
    let right = load(context, args, "other")?;
    let on = string_arg(args, "on")?;
    let (first, second) = on.split_once('=').unwrap_or((&on, &on));
    let left_key = left.column(first.trim())?;
    let right_key = right.column(second.trim())?;
    let mut partners: HashMap<&str, Vec<&Vec<String>>> = HashMap::new();
    for row in &right.rows {
        partners.entry(cell(row, right_key)).or_default().push(row);
    }
    let mut table = Table {
        columns: left.columns.clone(),
        rows: Vec::new(),
    };
    table.columns.extend(right.columns.iter().map(|name| {
        if left.columns.contains(name) {
            format!("other.{name}")
        } else {
            name.clone()
        }
    }));
    let mut alone = 0;
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for row in &left.rows {
        let key = cell(row, left_key);
        let Some(others) = partners.get(key) else {
            alone += 1;
            continue;
        };
        used.insert(key);
        for other in others {
            let mut joined = row.clone();
            joined.resize(left.columns.len(), String::new());
            joined.extend(other.iter().cloned());
            table.rows.push(joined);
            if table.rows.len() > 1_000_000 {
                return Err(failed(
                    "the join makes more than a million rows; the key repeats in both tables",
                ));
            }
        }
    }
    let unused = right
        .rows
        .iter()
        .filter(|row| !used.contains(cell(row, right_key)))
        .count();
    let picked = table.picked(args)?;
    let names: Vec<&str> = picked
        .iter()
        .map(|index| table.columns[*index].as_str())
        .collect();
    let page: Vec<Vec<String>> = table
        .rows
        .iter()
        .take(limit(args, 50)?)
        .map(|row| {
            picked
                .iter()
                .map(|index| cell(row, *index).to_owned())
                .collect()
        })
        .collect();
    Ok(format!(
        "{alone} rows only in the first table, {unused} only in the second\n{}",
        shown(&names, &page, table.rows.len())
    ))
}

fn check(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let table = source(context, args)?;
    let mut rows = Vec::new();
    let mut names = BTreeSet::new();
    for name in &table.columns {
        if name.is_empty() {
            rows.push("a column has no name".to_owned());
        } else if !names.insert(name.to_lowercase()) {
            rows.push(format!("the column {name} appears twice"));
        }
    }
    let key = optional_string(args, "key")?
        .map(|name| table.column(&name))
        .transpose()?;
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut whole: HashMap<&Vec<String>, usize> = HashMap::new();
    for (index, row) in table.rows.iter().enumerate() {
        let number = index + 1;
        if row.len() != table.columns.len() {
            rows.push(format!(
                "row {number} has {} cells, the header has {}",
                row.len(),
                table.columns.len()
            ));
        }
        if let Some(column) = key {
            let value = cell(row, column);
            if value.is_empty() {
                rows.push(format!("row {number} has no key"));
            } else if let Some(first) = seen.insert(value, number) {
                rows.push(format!(
                    "row {number} repeats the key {value} of row {first}"
                ));
            }
        }
        if let Some(first) = whole.insert(row, number) {
            rows.push(format!("row {number} is identical to row {first}"));
        }
        if let Some(column) = row.iter().position(|cell| cell.trim() != cell) {
            rows.push(format!(
                "row {number} has spaces around {}",
                table.columns.get(column).map_or("a cell", String::as_str)
            ));
        }
    }
    for (index, name) in table.columns.iter().enumerate() {
        let filled: Vec<&str> = table
            .rows
            .iter()
            .map(|row| cell(row, index))
            .filter(|cell| !cell.is_empty())
            .collect();
        let odd: Vec<&&str> = filled
            .iter()
            .filter(|cell| number(cell).is_none())
            .collect();
        if !odd.is_empty() && odd.len() * 10 < filled.len() {
            rows.push(format!(
                "{name} is mostly numbers but holds {}",
                clip(odd[0])
            ));
        }
        if filled.len() < table.rows.len() {
            rows.push(format!(
                "{name} is empty in {} rows",
                table.rows.len() - filled.len()
            ));
        }
    }
    Ok(report("problems", &rows, limit(args, 50)?))
}

fn typed(text: &str) -> Value {
    if text.is_empty() {
        return Value::Null;
    }
    let zero = text.trim_start_matches('-');
    if !(zero.len() > 1 && zero.starts_with('0') && !zero.starts_with("0."))
        && let Ok(value @ (Value::Number(_) | Value::Bool(_))) = serde_json::from_str::<Value>(text)
        && serde_json::to_string(&value).is_ok_and(|shown| shown == text)
    {
        return value;
    }
    json!(text)
}

fn convert(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let table = source(context, args)?;
    let most = limit(args, 500)?;
    let rows: Vec<&Vec<String>> = table.rows.iter().take(most).collect();
    let object = |row: &Vec<String>, before: &str, after: &str| -> String {
        let fields: Vec<String> = table
            .columns
            .iter()
            .enumerate()
            .map(|(index, name)| format!("{before}{}: {}", json!(name), typed(cell(row, index))))
            .collect();
        format!(
            "{{{}{after}}}",
            fields.join(if before.is_empty() { ", " } else { "," })
        )
    };
    let separated = |mark: char| -> String {
        std::iter::once(&table.columns)
            .chain(rows.iter().copied())
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        if cell.contains([mark, '"', '\n', '\r']) {
                            format!("\"{}\"", cell.replace('"', "\"\""))
                        } else {
                            cell.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(&mark.to_string())
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let text = match string_arg(args, "format")?.as_str() {
        "csv" => separated(','),
        "tsv" => separated('\t'),
        "json" => {
            let items: Vec<String> = rows
                .iter()
                .map(|row| format!("  {}", object(row, "\n    ", "\n  ")))
                .collect();
            format!("[\n{}\n]", items.join(",\n"))
        }
        "jsonl" => rows
            .iter()
            .map(|row| object(row, "", ""))
            .collect::<Vec<_>>()
            .join("\n"),
        "markdown" => {
            let line = |row: &Vec<String>| {
                format!(
                    "| {} |",
                    row.iter()
                        .map(|cell| cell.replace('|', "\\|").replace('\n', " "))
                        .collect::<Vec<_>>()
                        .join(" | ")
                )
            };
            let mut lines = vec![
                line(&table.columns),
                format!("|{}", " --- |".repeat(table.columns.len())),
            ];
            lines.extend(rows.iter().map(|row| line(row)));
            lines.join("\n")
        }
        other => return Err(invalid(format!("unknown format {other}"))),
    };
    Ok(if table.rows.len() > most {
        format!(
            "{text}\n… {} more rows; raise limit",
            table.rows.len() - most
        )
    } else {
        text
    })
}

fn compare(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let old = load(context, args, "path")?;
    let new = load(context, args, "other")?;
    let key = string_arg(args, "key")?;
    let keyed = |table: &Table| -> Result<BTreeMap<String, Vec<String>>, ToolError> {
        let column = table.column(&key)?;
        Ok(table
            .rows
            .iter()
            .map(|row| (cell(row, column).to_owned(), row.clone()))
            .collect())
    };
    let before = keyed(&old)?;
    let after = keyed(&new)?;
    let mut rows = Vec::new();
    for (id, row) in &before {
        let Some(other) = after.get(id) else {
            rows.push(format!("removed {id}"));
            continue;
        };
        let changes: Vec<String> = old
            .columns
            .iter()
            .enumerate()
            .filter_map(|(index, name)| {
                let at = new.columns.iter().position(|column| column == name)?;
                let (left, right) = (cell(row, index), cell(other, at));
                (left != right).then(|| format!("{name}: {} -> {}", clip(left), clip(right)))
            })
            .collect();
        if !changes.is_empty() {
            rows.push(format!("changed {id}: {}", changes.join("; ")));
        }
    }
    rows.extend(
        after
            .keys()
            .filter(|id| !before.contains_key(*id))
            .map(|id| format!("added {id}")),
    );
    let mut text = String::new();
    for name in old
        .columns
        .iter()
        .filter(|name| !new.columns.contains(name))
    {
        let _ = writeln!(text, "The column {name} is gone.");
    }
    for name in new
        .columns
        .iter()
        .filter(|name| !old.columns.contains(name))
    {
        let _ = writeln!(text, "The column {name} is new.");
    }
    Ok(text + &report("row changes", &rows, limit(args, 50)?))
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(super) fn quantile(sorted: &[f64], share: f64) -> f64 {
    let place = share * (sorted.len().saturating_sub(1)) as f64;
    let low = place.floor() as usize;
    let high = place.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * place.fract()
}

fn outliers(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let table = source(context, args)?;
    let column = table.column(&string_arg(args, "column")?)?;
    let values: Vec<(usize, f64)> = table
        .rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| Some((index + 1, number(cell(row, column))?)))
        .collect();
    if values.len() < 4 {
        return Err(invalid("the column needs at least four numbers"));
    }
    let mut sorted: Vec<f64> = values.iter().map(|value| value.1).collect();
    sorted.sort_by(f64::total_cmp);
    let low = quantile(&sorted, 0.25);
    let high = quantile(&sorted, 0.75);
    let reach = (high - low) * 1.5;
    let rows: Vec<String> = values
        .into_iter()
        .filter(|(_, value)| *value < low - reach || *value > high + reach)
        .map(|(row, value)| format!("row {row}: {value}"))
        .collect();
    Ok(format!(
        "The middle half lies between {low} and {high}.\n{}",
        report("unusual values", &rows, limit(args, 50)?)
    ))
}
