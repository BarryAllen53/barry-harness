use std::{collections::BTreeMap, fmt::Write as _};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, clip, existing, extension, input, invalid, limit, read_text,
    regex, report, size, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

const SOURCE: &str = "path s JSON, JSONL or TOML file; text s JSON text instead of a file; limit i Most rows, default 100";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "data_json" "query", "Pick values with a path such as users[*].name, items[2].id or **.version.", "path s JSON, JSONL or TOML file; text s JSON text instead of a file; query* s Path to pick; limit i Most rows, default 100", Run::Local(query)),
    tool!(Read "data_json" "search", "Find keys or values that match a pattern and show where they are.", "path s JSON, JSONL or TOML file; text s JSON text instead of a file; pattern* s Pattern; limit i Most rows, default 100", Run::Local(search)),
    tool!(Read "data_json" "shape", "Describe the structure of unknown JSON: every path, its types and how often it is missing.", SOURCE, Run::Local(shape)),
    tool!(Read "data_json" "compare", "List added, removed and changed values between two JSON or TOML files, ignoring key order and spacing.", "path* s Old file; other* s New file; limit i Most rows, default 100", Run::Local(compare)),
    tool!(Read "data_json" "validate", "Check JSON against a JSON Schema and list every problem.", "path* s JSON or TOML file; schema* s Schema file; limit i Most rows, default 100", Run::Local(validate)),
    tool!(Read "data_json" "flatten", "Turn nested JSON into one line per value.", SOURCE, Run::Local(flat)),
    tool!(Read "data_json" "weight", "Show which parts of a JSON document take the most space.", SOURCE, Run::Local(weight)),
    tool!(Read "data_json" "types", "Generate TypeScript, Rust, Python or Go types from sample JSON.", "path s JSON, JSONL or TOML file; text s JSON text instead of a file; language* typescript|rust|python|go Output language; name s Name of the top type, default Root", Run::Local(types)),
];

fn parse(text: &str, kind: &str) -> Result<Value, ToolError> {
    let text = text.trim_start_matches('\u{feff}');
    if kind == "toml" {
        let table: toml::Table =
            toml::from_str(text).map_err(|error| invalid(error.to_string()))?;
        return serde_json::to_value(table).map_err(|error| invalid(error.to_string()));
    }
    match serde_json::from_str(text) {
        Ok(value) => Ok(value),
        Err(error) => {
            let lines: Vec<&str> = text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect();
            if lines.len() > 1
                && let Ok(items) = lines
                    .iter()
                    .map(|line| serde_json::from_str::<Value>(line))
                    .collect::<Result<Vec<_>, _>>()
            {
                return Ok(Value::Array(items));
            }
            Err(invalid(format!("not valid JSON: {error}")))
        }
    }
}

fn load(context: &ToolContext<'_>, args: &Value, key: &str) -> Result<Value, ToolError> {
    let path = existing(context, args, key)?;
    parse(&read_text(&path)?, &extension(&path))
}

fn source(context: &ToolContext<'_>, args: &Value) -> Result<Value, ToolError> {
    if args["path"].is_string() && args["text"].is_null() {
        load(context, args, "path")
    } else {
        parse(&input(context, args)?, "json")
    }
}

fn child(path: &str, key: &str) -> String {
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '$'));
    match (path.is_empty(), plain) {
        (true, true) => key.to_owned(),
        (false, true) => format!("{path}.{key}"),
        (_, false) => format!("{path}[{key:?}]"),
    }
}

fn walk<'a>(value: &'a Value, path: &str, visit: &mut impl FnMut(&str, &'a Value)) {
    visit(path, value);
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                walk(item, &child(path, key), visit);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                walk(item, &format!("{path}[{index}]"), visit);
            }
        }
        _ => {}
    }
}

pub(super) fn flatten(value: &Value) -> Vec<(String, &Value)> {
    let mut found = Vec::new();
    walk(value, "", &mut |path, item| {
        let leaf = match item {
            Value::Object(fields) => fields.is_empty(),
            Value::Array(items) => items.is_empty(),
            _ => true,
        };
        if leaf {
            found.push((path.to_owned(), item));
        }
    });
    found
}

enum Step {
    Key(String),
    Any,
    Deep,
    Last(usize),
    Between(usize, usize),
    Filter(Vec<Step>, String, Option<Value>),
}

fn unknown_query(part: &str) -> ToolError {
    invalid(format!(
        "{part} is not understood. A query is a path such as users[0].name, users[*].name, users[-1], users[0:5], **.id or users[?(@.age > 30)].name"
    ))
}

fn steps(query: &str) -> Result<Vec<Step>, ToolError> {
    let query = query.trim();
    if let Some(pointer) = query.strip_prefix('/') {
        return Ok(pointer
            .split('/')
            .map(|key| Step::Key(key.replace("~1", "/").replace("~0", "~")))
            .collect());
    }
    let letters: Vec<char> = query.trim_start_matches(['$', '@']).chars().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < letters.len() {
        match letters[at] {
            '.' => {
                if letters.get(at + 1) == Some(&'.') {
                    found.push(Step::Deep);
                    at += 1;
                }
                at += 1;
            }
            '[' => {
                let end = closing(&letters, at).ok_or_else(|| unknown_query(query))?;
                let inside: String = letters[at + 1..end].iter().collect();
                found.push(bracket(inside.trim())?);
                at = end + 1;
            }
            open @ ('"' | '\'') => {
                let length = letters[at + 1..]
                    .iter()
                    .position(|letter| *letter == open)
                    .ok_or_else(|| unknown_query(query))?;
                found.push(Step::Key(letters[at + 1..=at + length].iter().collect()));
                at += length + 2;
            }
            _ => {
                let length = letters[at..]
                    .iter()
                    .take_while(|letter| !matches!(letter, '.' | '['))
                    .count();
                let key: String = letters[at..at + length].iter().collect();
                if key.contains(['|', '(', ')', '?']) {
                    return Err(unknown_query(key.trim()));
                }
                found.push(match key.as_str() {
                    "*" => Step::Any,
                    "**" => Step::Deep,
                    _ => Step::Key(key),
                });
                at += length;
            }
        }
    }
    Ok(found)
}

fn closing(letters: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    for (at, letter) in letters.iter().enumerate().skip(open) {
        match (quote, letter) {
            (Some(mark), _) if letter == mark => quote = None,
            (None, '"' | '\'') => quote = Some(letter),
            (None, '[') => depth += 1,
            (None, ']') => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

fn bracket(text: &str) -> Result<Step, ToolError> {
    if text == "*" {
        return Ok(Step::Any);
    }
    for quote in ['"', '\''] {
        if let Some(key) = text
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return Ok(Step::Key(key.to_owned()));
        }
    }
    if let Some(back) = text.strip_prefix('-') {
        return back
            .parse()
            .ok()
            .filter(|back| *back > 0)
            .map(Step::Last)
            .ok_or_else(|| unknown_query(text));
    }
    if let Some(filter) = text.strip_prefix('?') {
        let filter = filter.trim();
        let filter = filter
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(filter);
        let signs = ["==", "!=", ">=", "<=", ">", "<"];
        let split = signs
            .iter()
            .filter_map(|sign| filter.find(sign).map(|at| (at, *sign)))
            .min_by_key(|(at, sign)| (*at, std::cmp::Reverse(sign.len())));
        let Some((at, sign)) = split else {
            return Ok(Step::Filter(steps(filter)?, String::new(), None));
        };
        let raw = filter[at + sign.len()..].trim();
        let value = raw
            .strip_prefix('\'')
            .and_then(|rest| rest.strip_suffix('\''))
            .map_or_else(
                || serde_json::from_str(raw).map_err(|_| unknown_query(raw)),
                |text| Ok(Value::String(text.to_owned())),
            )?;
        return Ok(Step::Filter(
            steps(&filter[..at])?,
            sign.to_owned(),
            Some(value),
        ));
    }
    if let Some((from, to)) = text.split_once(':') {
        let edge = |text: &str, usual| {
            if text.is_empty() {
                Ok(usual)
            } else {
                text.parse().map_err(|_| unknown_query(text))
            }
        };
        return Ok(Step::Between(edge(from, 0)?, edge(to, usize::MAX)?));
    }
    if text.is_empty() || text.contains([',', '(', ')']) {
        return Err(unknown_query(text));
    }
    Ok(Step::Key(text.to_owned()))
}

fn passes(item: &Value, inner: &[Step], sign: &str, wanted: Option<&Value>) -> bool {
    let mut found = Vec::new();
    pick(item, "", inner, &mut found);
    let Some((_, value)) = found.first() else {
        return false;
    };
    let Some(wanted) = wanted else {
        return true;
    };
    let order = match (value, wanted) {
        (Value::Number(left), Value::Number(right)) => left.as_f64().partial_cmp(&right.as_f64()),
        (Value::String(left), Value::String(right)) => Some(left.cmp(right)),
        _ => None,
    };
    match sign {
        "==" => *value == wanted || order.is_some_and(std::cmp::Ordering::is_eq),
        "!=" => *value != wanted && !order.is_some_and(std::cmp::Ordering::is_eq),
        ">" => order.is_some_and(std::cmp::Ordering::is_gt),
        "<" => order.is_some_and(std::cmp::Ordering::is_lt),
        ">=" => order.is_some_and(std::cmp::Ordering::is_ge),
        _ => order.is_some_and(std::cmp::Ordering::is_le),
    }
}

fn pick<'a>(value: &'a Value, path: &str, steps: &[Step], found: &mut Vec<(String, &'a Value)>) {
    if found.len() >= 10_000 {
        return;
    }
    let Some(step) = steps.first() else {
        if !found.iter().any(|(seen, _)| seen == path) {
            found.push((path.to_owned(), value));
        }
        return;
    };
    let deep = matches!(step, Step::Deep);
    if deep {
        pick(value, path, &steps[1..], found);
    }
    let rest = if deep { steps } else { &steps[1..] };
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                let wanted = match step {
                    Step::Key(name) => name == key,
                    Step::Any | Step::Deep => true,
                    Step::Filter(inner, sign, wanted) => passes(item, inner, sign, wanted.as_ref()),
                    Step::Last(_) | Step::Between(..) => false,
                };
                if wanted {
                    pick(item, &child(path, key), rest, found);
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let wanted = match step {
                    Step::Key(name) => *name == index.to_string(),
                    Step::Any | Step::Deep => true,
                    Step::Last(back) => index + back == items.len(),
                    Step::Between(from, to) => (*from..*to).contains(&index),
                    Step::Filter(inner, sign, wanted) => passes(item, inner, sign, wanted.as_ref()),
                };
                if wanted {
                    pick(item, &format!("{path}[{index}]"), rest, found);
                }
            }
        }
        _ => {}
    }
}

fn query(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let value = source(context, args)?;
    let mut found = Vec::new();
    pick(&value, "", &steps(&string_arg(args, "query")?)?, &mut found);
    if found.is_empty() {
        let keys: Vec<&str> = match &value {
            Value::Object(fields) => fields.keys().take(30).map(String::as_str).collect(),
            _ => Vec::new(),
        };
        return Ok(if let Value::Array(items) = &value {
            format!(
                "No values found. The top is a list with {} items.",
                items.len()
            )
        } else {
            format!(
                "No values found. The keys at the top are {}.",
                keys.join(", ")
            )
        });
    }
    let rows: Vec<String> = found
        .iter()
        .map(|(path, item)| {
            let text: String = item.to_string().chars().take(2000).collect();
            format!("{path} = {text}")
        })
        .collect();
    Ok(report("values", &rows, limit(args, 100)?))
}

fn search(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let pattern = regex(&string_arg(args, "pattern")?)?;
    let value = source(context, args)?;
    let mut rows = Vec::new();
    walk(&value, "", &mut |path, item| {
        let key = path.rsplit(['.', '[']).next().unwrap_or_default();
        let inside = match item {
            Value::String(text) => pattern.is_match(text),
            Value::Number(_) | Value::Bool(_) => pattern.is_match(&item.to_string()),
            _ => false,
        };
        if inside || pattern.is_match(key) {
            rows.push(format!("{path} = {}", clip(&item.to_string())));
        }
    });
    Ok(report("matches", &rows, limit(args, 100)?))
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "text",
        Value::Array(_) => "list",
        Value::Object(_) => "object",
    }
}

struct Seen<'a> {
    kinds: BTreeMap<&'static str, usize>,
    sample: &'a Value,
}

fn shape(context: &ToolContext<'_>, args: &Value) -> Outcome {
    fn visit<'a>(value: &'a Value, path: &str, seen: &mut BTreeMap<String, Seen<'a>>) {
        *seen
            .entry(path.to_owned())
            .or_insert_with(|| Seen {
                kinds: BTreeMap::new(),
                sample: value,
            })
            .kinds
            .entry(kind(value))
            .or_default() += 1;
        match value {
            Value::Object(fields) => {
                for (key, item) in fields {
                    visit(item, &child(path, key), seen);
                }
            }
            Value::Array(items) => {
                for item in items {
                    visit(item, &format!("{path}[*]"), seen);
                }
            }
            _ => {}
        }
    }
    let value = source(context, args)?;
    let mut seen = BTreeMap::new();
    visit(&value, "", &mut seen);
    let mut rows = Vec::new();
    for (path, facts) in &seen {
        let total: usize = facts.kinds.values().sum();
        let parent = path.rsplit_once('.').map_or("", |(parent, _)| parent);
        let owners = seen
            .get(parent)
            .and_then(|parent| parent.kinds.get("object"))
            .copied()
            .unwrap_or(total);
        let kinds: Vec<&str> = facts.kinds.keys().copied().collect();
        let missing = if owners > total && !path.ends_with("[*]") {
            format!(", missing in {} of {owners}", owners - total)
        } else {
            String::new()
        };
        let sample = if facts.sample.is_object() || facts.sample.is_array() {
            String::new()
        } else {
            format!(", such as {}", clip(&facts.sample.to_string()))
        };
        let shown = if path.is_empty() { "(top)" } else { path };
        rows.push(format!(
            "{shown}: {} x{total}{missing}{sample}",
            kinds.join(" or ")
        ));
    }
    Ok(report("paths", &rows, limit(args, 100)?))
}

fn differences(old: &Value, new: &Value, path: &str, rows: &mut Vec<String>) {
    let shown = if path.is_empty() { "(top)" } else { path };
    match (old, new) {
        (Value::Object(left), Value::Object(right)) => {
            for (key, item) in left {
                match right.get(key) {
                    Some(other) => differences(item, other, &child(path, key), rows),
                    None => rows.push(format!(
                        "removed {} (was {})",
                        child(path, key),
                        clip(&item.to_string())
                    )),
                }
            }
            for (key, item) in right.iter().filter(|(key, _)| !left.contains_key(*key)) {
                rows.push(format!(
                    "added {} = {}",
                    child(path, key),
                    clip(&item.to_string())
                ));
            }
        }
        (Value::Array(left), Value::Array(right)) => {
            for (index, (item, other)) in left.iter().zip(right).enumerate() {
                differences(item, other, &format!("{path}[{index}]"), rows);
            }
            for (index, item) in left.iter().enumerate().skip(right.len()) {
                rows.push(format!(
                    "removed {path}[{index}] (was {})",
                    clip(&item.to_string())
                ));
            }
            for (index, item) in right.iter().enumerate().skip(left.len()) {
                rows.push(format!(
                    "added {path}[{index}] = {}",
                    clip(&item.to_string())
                ));
            }
        }
        _ if old == new => {}
        _ => rows.push(format!(
            "changed {shown}: {} -> {}",
            clip(&old.to_string()),
            clip(&new.to_string())
        )),
    }
}

fn compare(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    differences(
        &load(context, args, "path")?,
        &load(context, args, "other")?,
        "",
        &mut rows,
    );
    Ok(report("differences", &rows, limit(args, 100)?))
}

struct Checker<'a> {
    root: &'a Value,
    rows: Vec<String>,
}

impl Checker<'_> {
    fn check(&mut self, schema: &Value, value: &Value, path: &str, depth: usize) {
        let shown = if path.is_empty() { "(top)" } else { path };
        if depth > 64 || self.rows.len() > 1000 {
            return;
        }
        if schema == &Value::Bool(false) {
            self.rows.push(format!("{shown}: not allowed"));
            return;
        }
        if let Some(address) = schema["$ref"].as_str() {
            match address
                .strip_prefix('#')
                .and_then(|pointer| self.root.pointer(pointer))
            {
                Some(found) => self.check(&found.clone(), value, path, depth + 1),
                None => self.rows.push(format!(
                    "{shown}: the schema reference {address} is not in this file"
                )),
            }
        }
        let allowed: Vec<&str> = match &schema["type"] {
            Value::String(one) => vec![one],
            Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        let fits = |wanted: &&str| match *wanted {
            "string" => value.is_string(),
            "integer" => {
                value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
            }
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            "null" => value.is_null(),
            _ => false,
        };
        if !allowed.is_empty() && !allowed.iter().any(fits) {
            self.rows.push(format!(
                "{shown}: expected {}, found {}",
                allowed.join(" or "),
                kind(value)
            ));
            return;
        }
        if let Some(choices) = schema["enum"].as_array()
            && !choices.contains(value)
        {
            self.rows.push(format!(
                "{shown}: {} is not one of {}",
                clip(&value.to_string()),
                clip(&schema["enum"].to_string())
            ));
        }
        if let Some(only) = schema.get("const")
            && only != value
        {
            self.rows.push(format!("{shown}: must be {only}"));
        }
        self.bounds(schema, value, shown);
        self.combined(schema, value, path, depth);
        if let Value::Object(fields) = value {
            for key in schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !fields.contains_key(key) {
                    self.rows.push(format!("{shown}: {key} is missing"));
                }
            }
            for (key, item) in fields {
                if let Some(inner) = schema["properties"].get(key) {
                    self.check(inner, item, &child(path, key), depth + 1);
                } else if !schema["additionalProperties"].is_null()
                    && schema["patternProperties"].is_null()
                {
                    self.check(
                        &schema["additionalProperties"],
                        item,
                        &child(path, key),
                        depth + 1,
                    );
                }
            }
        }
        if let (Value::Array(items), true) = (value, schema["items"].is_object()) {
            for (index, item) in items.iter().enumerate() {
                self.check(
                    &schema["items"],
                    item,
                    &format!("{path}[{index}]"),
                    depth + 1,
                );
            }
        }
    }

    fn bounds(&mut self, schema: &Value, value: &Value, shown: &str) {
        let length = match value {
            Value::String(text) => {
                Some((text.chars().count(), "minLength", "maxLength", "characters"))
            }
            Value::Array(items) => Some((items.len(), "minItems", "maxItems", "items")),
            _ => None,
        };
        if let Some((length, least, most, unit)) = length {
            let length = length as u64;
            if schema[least].as_u64().is_some_and(|limit| length < limit)
                || schema[most].as_u64().is_some_and(|limit| length > limit)
            {
                self.rows.push(format!(
                    "{shown}: {length} {unit} is outside the allowed length"
                ));
            }
        }
        if let Some(number) = value.as_f64() {
            let outside = schema["minimum"]
                .as_f64()
                .is_some_and(|limit| number < limit)
                || schema["maximum"]
                    .as_f64()
                    .is_some_and(|limit| number > limit)
                || schema["exclusiveMinimum"]
                    .as_f64()
                    .is_some_and(|limit| number <= limit)
                || schema["exclusiveMaximum"]
                    .as_f64()
                    .is_some_and(|limit| number >= limit);
            if outside {
                self.rows
                    .push(format!("{shown}: {number} is outside the allowed range"));
            }
        }
        if let (Some(text), Some(pattern)) = (value.as_str(), schema["pattern"].as_str())
            && regex::Regex::new(pattern).is_ok_and(|pattern| !pattern.is_match(text))
        {
            self.rows.push(format!("{shown}: does not match {pattern}"));
        }
    }

    fn combined(&mut self, schema: &Value, value: &Value, path: &str, depth: usize) {
        for inner in schema["allOf"].as_array().into_iter().flatten() {
            self.check(inner, value, path, depth + 1);
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(choices) = schema[key].as_array() {
                let root = self.root;
                let fits = choices
                    .iter()
                    .filter(|inner| {
                        let mut trial = Checker {
                            root,
                            rows: Vec::new(),
                        };
                        trial.check(inner, value, path, depth + 1);
                        trial.rows.is_empty()
                    })
                    .count();
                if fits == 0 || (key == "oneOf" && fits > 1) {
                    let shown = if path.is_empty() { "(top)" } else { path };
                    self.rows.push(format!(
                        "{shown}: fits {fits} of the {} choices in {key}",
                        choices.len()
                    ));
                }
            }
        }
    }
}

fn validate(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let schema = load(context, args, "schema")?;
    let value = load(context, args, "path")?;
    let mut checker = Checker {
        root: &schema,
        rows: Vec::new(),
    };
    checker.check(&schema, &value, "", 0);
    if checker.rows.is_empty() {
        return Ok("The file fits the schema.".to_owned());
    }
    Ok(report("problems", &checker.rows, limit(args, 100)?))
}

fn flat(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let value = source(context, args)?;
    let rows: Vec<String> = flatten(&value)
        .into_iter()
        .map(|(path, item)| format!("{path} = {}", clip(&item.to_string())))
        .collect();
    Ok(report("values", &rows, limit(args, 100)?))
}

fn weight(context: &ToolContext<'_>, args: &Value) -> Outcome {
    fn visit(value: &Value, path: &str, rows: &mut Vec<(usize, String)>) -> usize {
        let bytes = match value {
            Value::Object(fields) => {
                2 + fields
                    .iter()
                    .map(|(key, item)| key.len() + 4 + visit(item, &child(path, key), rows))
                    .sum::<usize>()
            }
            Value::Array(items) => {
                2 + items
                    .iter()
                    .map(|item| 1 + visit(item, &format!("{path}[*]"), rows))
                    .sum::<usize>()
            }
            _ => value.to_string().len(),
        };
        rows.push((bytes, path.to_owned()));
        bytes
    }
    let value = source(context, args)?;
    let mut parts = Vec::new();
    let total = visit(&value, "", &mut parts).max(1);
    let mut sums: BTreeMap<String, usize> = BTreeMap::new();
    for (bytes, path) in parts {
        *sums.entry(path).or_default() += bytes;
    }
    let rows: Vec<String> = super::ranked(sums)
        .into_iter()
        .map(|(path, bytes)| {
            let shown = if path.is_empty() {
                "(top)"
            } else {
                path.as_str()
            };
            format!("{}% {}  {shown}", bytes * 100 / total, size(bytes as u64))
        })
        .collect();
    Ok(report("parts, largest first", &rows, limit(args, 100)?))
}

struct Writer<'a> {
    language: &'a str,
    done: Vec<(String, String)>,
}

fn pascal(text: &str) -> String {
    let mut name = String::new();
    for part in text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
    {
        let mut chars = part.chars();
        name.extend(chars.next().into_iter().flat_map(char::to_uppercase));
        name.push_str(chars.as_str());
    }
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert(0, 'T');
    }
    name
}

impl Writer<'_> {
    fn unknown(&self) -> &'static str {
        match self.language {
            "typescript" => "unknown",
            "rust" => "serde_json::Value",
            "python" => "Any",
            _ => "any",
        }
    }

    fn optional(&self, inner: &str) -> String {
        match self.language {
            "typescript" => format!("{inner} | null"),
            "rust" => format!("Option<{inner}>"),
            "python" => format!("{inner} | None"),
            _ => format!("*{inner}"),
        }
    }

    fn list(&self, inner: &str) -> String {
        match self.language {
            "typescript" if inner.contains(' ') => format!("({inner})[]"),
            "typescript" => format!("{inner}[]"),
            "rust" => format!("Vec<{inner}>"),
            "python" => format!("list[{inner}]"),
            _ => format!("[]{inner}"),
        }
    }

    fn scalar(&self, kind: &str) -> &'static str {
        match (self.language, kind) {
            ("typescript" | "go", "text") => "string",
            ("typescript", "integer" | "number") => "number",
            ("typescript", _) => "boolean",
            ("rust", "text") => "String",
            ("rust", "integer") => "i64",
            ("rust", "number") => "f64",
            ("python", "text") => "str",
            ("python", "integer") => "int",
            ("python", "number") => "float",
            ("go", "integer") => "int64",
            ("go", "number") => "float64",
            _ => "bool",
        }
    }

    fn of(&mut self, samples: &[&Value], name: &str) -> String {
        let present: Vec<&Value> = samples
            .iter()
            .copied()
            .filter(|value| !value.is_null())
            .collect();
        let mut kinds: Vec<&str> = present.iter().map(|value| kind(value)).collect();
        kinds.sort_unstable();
        kinds.dedup();
        if kinds == ["integer", "number"] {
            kinds = vec!["number"];
        }
        let inner = match kinds.as_slice() {
            ["object"] => self.object(&present, name),
            ["list"] => {
                let items: Vec<&Value> = present
                    .iter()
                    .filter_map(|value| value.as_array())
                    .flatten()
                    .collect();
                let single = name
                    .strip_suffix('s')
                    .filter(|short| short.len() > 2)
                    .unwrap_or(name);
                let item = self.of(&items, single);
                self.list(&item)
            }
            [one] => self.scalar(one).to_owned(),
            _ => return self.unknown().to_owned(),
        };
        if present.len() < samples.len() {
            self.optional(&inner)
        } else {
            inner
        }
    }

    fn object(&mut self, samples: &[&Value], name: &str) -> String {
        let mut fields: BTreeMap<&String, Vec<&Value>> = BTreeMap::new();
        for sample in samples.iter().filter_map(|value| value.as_object()) {
            for (key, item) in sample {
                fields.entry(key).or_default().push(item);
            }
        }
        let mut body = String::new();
        for (key, items) in fields {
            let missing = items.len() < samples.len();
            let mut found = self.of(&items, &pascal(key));
            let simple = !key.is_empty()
                && !key.starts_with(|c: char| c.is_ascii_digit())
                && key.chars().all(|c| c.is_alphanumeric() || c == '_');
            let snake = snake(key);
            let _ = match self.language {
                "typescript" => {
                    let key = if simple {
                        key.clone()
                    } else {
                        format!("{key:?}")
                    };
                    writeln!(body, "  {key}{}: {found};", if missing { "?" } else { "" })
                }
                "rust" => {
                    if missing && !found.starts_with("Option<") {
                        found = format!("Option<{found}>");
                    }
                    if snake != *key {
                        let _ = writeln!(body, "    #[serde(rename = {key:?})]");
                    }
                    writeln!(body, "    pub {snake}: {found},")
                }
                "python" => {
                    if missing {
                        found = format!("NotRequired[{found}]");
                    }
                    writeln!(body, "    {key:?}: {found},")
                }
                _ => writeln!(
                    body,
                    "\t{} {found} `json:\"{key}{}\"`",
                    pascal(key),
                    if missing { ",omitempty" } else { "" }
                ),
            };
        }
        if let Some((existing, _)) = self.done.iter().find(|(_, other)| *other == body) {
            return existing.clone();
        }
        let mut unique = name.to_owned();
        let mut number = 2;
        while self.done.iter().any(|(other, _)| *other == unique) {
            unique = format!("{name}{number}");
            number += 1;
        }
        self.done.push((unique.clone(), body));
        unique
    }
}

fn snake(key: &str) -> String {
    let mut name = String::new();
    let mut lower = false;
    for c in key.chars() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && lower {
                name.push('_');
            }
            lower = c.is_lowercase() || c.is_ascii_digit();
            name.extend(c.to_lowercase());
        } else {
            name.push('_');
            lower = false;
        }
    }
    if matches!(
        name.as_str(),
        "type"
            | "match"
            | "ref"
            | "use"
            | "fn"
            | "mod"
            | "move"
            | "in"
            | "for"
            | "impl"
            | "where"
            | "loop"
            | "async"
            | "enum"
            | "struct"
            | "trait"
            | "static"
            | "const"
            | "let"
            | "pub"
            | "if"
            | "else"
            | "while"
            | "return"
            | "as"
            | "box"
            | "dyn"
            | "abstract"
            | "final"
            | "override"
            | "virtual"
            | "yield"
            | "try"
            | "macro"
            | "gen"
    ) {
        return format!("r#{name}");
    }
    if name.is_empty()
        || name.starts_with(|c: char| c.is_ascii_digit())
        || matches!(name.as_str(), "self" | "super" | "crate" | "_")
    {
        return format!("field_{name}");
    }
    name
}

fn types(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let language = string_arg(args, "language")?;
    let name = pascal(&optional_string(args, "name")?.unwrap_or_else(|| "Root".to_owned()));
    let value = source(context, args)?;
    let mut writer = Writer {
        language: &language,
        done: Vec::new(),
    };
    let top = writer.of(&[&value], &name);
    let mut text = String::new();
    for (name, body) in &writer.done {
        let _ = match language.as_str() {
            "typescript" => writeln!(text, "export interface {name} {{\n{body}}}\n"),
            "rust" => writeln!(
                text,
                "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]\npub struct {name} {{\n{body}}}\n"
            ),
            "python" => writeln!(text, "{name} = TypedDict({name:?}, {{\n{body}}})\n"),
            _ => writeln!(text, "type {name} struct {{\n{body}}}\n"),
        };
    }
    if language == "python" {
        text.insert_str(0, "from typing import Any, NotRequired, TypedDict\n\n");
    }
    if top != name {
        let _ = write!(text, "The document itself is {top}");
    }
    Ok(text)
}

enum Part {
    Object(Vec<(String, usize, Span)>),
    Array(Vec<Span>),
    Other,
}

struct Span {
    start: usize,
    end: usize,
    part: Part,
}

fn blank(text: &str, mut at: usize) -> usize {
    while text.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

fn quoted(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = start + 1;
    while at < bytes.len() && bytes[at] != b'"' {
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    (at + 1).min(bytes.len())
}

fn span(text: &str, start: usize) -> Span {
    let bytes = text.as_bytes();
    let start = blank(text, start);
    match bytes.get(start) {
        Some(b'{') => {
            let mut fields = Vec::new();
            let mut at = blank(text, start + 1);
            while bytes.get(at) == Some(&b'"') {
                let end = quoted(text, at);
                let key = serde_json::from_str(&text[at..end]).unwrap_or_default();
                let value = span(text, blank(text, end) + 1);
                let next = blank(text, value.end);
                fields.push((key, at, value));
                at = if bytes.get(next) == Some(&b',') {
                    blank(text, next + 1)
                } else {
                    next
                };
            }
            Span {
                start,
                end: at + 1,
                part: Part::Object(fields),
            }
        }
        Some(b'[') => {
            let mut items = Vec::new();
            let mut at = blank(text, start + 1);
            while at < bytes.len() && bytes[at] != b']' {
                let value = span(text, at);
                let next = blank(text, value.end);
                items.push(value);
                at = if bytes.get(next) == Some(&b',') {
                    blank(text, next + 1)
                } else {
                    next
                };
            }
            Span {
                start,
                end: at + 1,
                part: Part::Array(items),
            }
        }
        Some(b'"') => Span {
            start,
            end: quoted(text, start),
            part: Part::Other,
        },
        _ => {
            let length = bytes[start.min(bytes.len())..]
                .iter()
                .take_while(|byte| {
                    !matches!(byte, b',' | b'}' | b']') && !byte.is_ascii_whitespace()
                })
                .count();
            Span {
                start,
                end: start + length,
                part: Part::Other,
            }
        }
    }
}

pub(super) fn rewrite(text: &str, pointer: &str, value: Option<&str>) -> Outcome {
    if let Some(plain) = text.strip_prefix('\u{feff}') {
        return rewrite(plain, pointer, value).map(|new| format!("\u{feff}{new}"));
    }
    serde_json::from_str::<Value>(text)
        .map_err(|error| invalid(format!("the file is not plain JSON: {error}")))?;
    let keys: Vec<String> = pointer
        .strip_prefix('/')
        .ok_or_else(|| invalid("pointer must start with a slash, such as /scripts/test"))?
        .split('/')
        .map(|key| key.replace("~1", "/").replace("~0", "~"))
        .collect();
    let (last, parents) = keys
        .split_last()
        .ok_or_else(|| invalid("pointer is empty"))?;
    let missing = || invalid(format!("{pointer} is not in the file; nothing was written"));
    let mut current = span(text, 0);
    for key in parents {
        current = match current.part {
            Part::Object(fields) => fields
                .into_iter()
                .find(|(name, _, _)| name == key)
                .map(|(_, _, value)| value),
            Part::Array(items) => key
                .parse::<usize>()
                .ok()
                .and_then(|index| items.into_iter().nth(index)),
            Part::Other => None,
        }
        .ok_or_else(missing)?;
    }
    let (starts, spans, found, object) = match &current.part {
        Part::Object(fields) => (
            fields.iter().map(|field| field.1).collect::<Vec<_>>(),
            fields
                .iter()
                .map(|field| (field.2.start, field.2.end))
                .collect::<Vec<_>>(),
            fields.iter().position(|field| field.0 == *last),
            true,
        ),
        Part::Array(items) => (
            items.iter().map(|item| item.start).collect(),
            items.iter().map(|item| (item.start, item.end)).collect(),
            last.parse::<usize>()
                .ok()
                .filter(|index| *index < items.len()),
            false,
        ),
        Part::Other => return Err(missing()),
    };
    let mut new = text.to_owned();
    match (value, found) {
        (Some(value), Some(index)) => new.replace_range(spans[index].0..spans[index].1, value),
        (Some(value), None) => {
            if !object && last != "-" && last.parse() != Ok(starts.len()) {
                return Err(missing());
            }
            let entry = if object {
                format!("{}: {value}", Value::String(last.clone()))
            } else {
                value.to_owned()
            };
            if let (Some(first), Some(end)) = (starts.first(), spans.last()) {
                let gap = &text[current.start + 1..*first];
                let gap = if gap.is_empty() && starts.len() > 1 {
                    " "
                } else {
                    gap
                };
                new.insert_str(end.1, &format!(",{gap}{entry}"));
            } else {
                let before = text[..current.start]
                    .rsplit('\n')
                    .next()
                    .unwrap_or_default();
                let indent: String = before.chars().take_while(|c| c.is_whitespace()).collect();
                let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
                let body = if text.contains('\n') {
                    format!("{ending}{indent}  {entry}{ending}{indent}")
                } else {
                    entry
                };
                new.replace_range(current.start + 1..current.end - 1, &body);
            }
        }
        (None, Some(index)) => {
            let cut = if let Some(next) = starts.get(index + 1) {
                starts[index]..*next
            } else if index > 0 {
                spans[index - 1].1..spans[index].1
            } else {
                current.start + 1..current.end - 1
            };
            new.replace_range(cut, "");
        }
        (None, None) => return Err(missing()),
    }
    Ok(new)
}
