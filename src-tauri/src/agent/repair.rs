use bh_types::{JsonText, ToolOrigin, ToolSpec, ToolUseBlock};
use serde_json::{Map, Value};

const MAX_DEPTH: usize = 6;

const ALIASES: &[(&str, &str)] = &[
    ("bash", "run_shell"),
    ("shell", "run_shell"),
    ("powershell", "run_shell"),
    ("run_command", "run_shell"),
    ("execute_command", "run_shell"),
    ("run_terminal_cmd", "run_shell"),
    ("read", "read_file"),
    ("view", "read_file"),
    ("cat", "read_file"),
    ("write", "write_file"),
    ("create_file", "write_file"),
    ("edit", "edit_file"),
    ("str_replace", "edit_file"),
    ("search_replace", "edit_file"),
    ("multiedit", "multi_edit"),
    ("ls", "list_dir"),
    ("list_files", "list_dir"),
    ("list_directory", "list_dir"),
    ("search_files", "grep"),
    ("grep_search", "grep"),
    ("find_files", "glob"),
    ("file_search", "glob"),
    ("todowrite", "todo_write"),
    ("webfetch", "web_fetch"),
    ("websearch", "web_search"),
];

const FIELDS: &[(&str, &str)] = &[
    ("file_path", "path"),
    ("filename", "path"),
    ("file", "path"),
    ("filepath", "path"),
    ("dir", "path"),
    ("cmd", "command"),
    ("cwd", "folder"),
    ("workdir", "folder"),
    ("working_directory", "folder"),
    ("directory", "folder"),
    ("regex", "pattern"),
    ("query", "pattern"),
    ("commit", "rev"),
    ("revision", "rev"),
    ("ref", "rev"),
    ("glob", "include"),
];

fn alias(name: &str, catalog: &[ToolSpec]) -> Option<String> {
    let wanted = snake(name);
    let known = |name: &str| {
        catalog
            .iter()
            .any(|tool| tool.origin == ToolOrigin::Builtin && tool.name == name)
    };
    if known(&wanted) {
        return Some(wanted);
    }
    ALIASES
        .iter()
        .find(|(from, to)| wanted.replace('_', "") == from.replace('_', "") && known(to))
        .map(|(_, to)| (*to).to_owned())
}

fn snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut lower = false;
    for character in name.chars() {
        if character.is_ascii_uppercase() && lower {
            out.push('_');
        }
        lower = character.is_ascii_lowercase() || character.is_ascii_digit();
        out.push(if character == '-' {
            '_'
        } else {
            character.to_ascii_lowercase()
        });
    }
    out
}

pub(super) fn unknown(name: &str, catalog: &[ToolSpec]) -> String {
    let projected = super::families::project(catalog);
    let names = projected
        .iter()
        .chain(catalog)
        .map(|tool| tool.name.as_str());
    let close = bh_tools::suggest::closest(name, names);
    if close.is_empty() {
        format!("there is no tool named {name}. Find the right one with tool_search.")
    } else {
        format!(
            "there is no tool named {name}. Did you mean {}?",
            close.join(", ")
        )
    }
}

pub(super) fn call(call: &mut ToolUseBlock, catalog: &[ToolSpec]) {
    if !catalog.iter().any(|tool| tool.name == call.name) {
        let Some(name) = alias(&call.name, catalog) else {
            return;
        };
        tracing::debug!(called = %call.name, tool = %name, "a tool alias was resolved");
        call.name = name;
    }
    let Some(spec) = catalog.iter().find(|tool| tool.name == call.name) else {
        return;
    };
    let (Ok(schema), Ok(value)) = (
        serde_json::from_str::<Value>(spec.input_schema.get()),
        serde_json::from_str::<Value>(call.arguments.as_str()),
    ) else {
        return;
    };
    let mut fixed = arguments(value.clone(), &schema, 0);
    if spec.origin == ToolOrigin::Builtin
        && let Value::Object(fields) = &mut fixed
    {
        rename(fields, &schema);
        fixed = arguments(fixed, &schema, 0);
        if call.name == "apply_patch"
            && let Some(patch) = fixed["patch"].as_str().map(str::to_owned)
        {
            fixed["patch"] = bh_tools::from_unified(&patch).into();
        }
    }
    if fixed != value
        && let Ok(text) = JsonText::new(fixed.to_string())
    {
        call.arguments = text;
    }
}

fn rename(fields: &mut Map<String, Value>, schema: &Value) {
    let Some(known) = schema["properties"].as_object() else {
        return;
    };
    let unknown: Vec<String> = fields
        .keys()
        .filter(|key| !known.contains_key(*key))
        .cloned()
        .collect();
    for key in unknown {
        let plain = snake(&key);
        let target = if known.contains_key(&plain) {
            Some(plain.as_str())
        } else {
            FIELDS
                .iter()
                .find(|(from, to)| *from == plain && known.contains_key(*to))
                .map(|(_, to)| *to)
        };
        if let Some(target) = target
            && !fields.contains_key(target)
            && let Some(value) = fields.remove(&key)
        {
            fields.insert(target.to_owned(), value);
        }
    }
}

fn single_type(schema: &Value) -> Option<&str> {
    ["anyOf", "oneOf", "allOf", "enum", "const", "$ref"]
        .iter()
        .all(|key| schema.get(*key).is_none())
        .then(|| schema["type"].as_str())
        .flatten()
}

pub(super) fn arguments(value: Value, schema: &Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return value;
    }
    let Some(kind) = single_type(schema) else {
        return value;
    };
    match (kind, value) {
        ("object", Value::String(text)) => match serde_json::from_str::<Value>(&text) {
            Ok(parsed @ Value::Object(_)) => arguments(parsed, schema, depth + 1),
            _ => Value::String(text),
        },
        ("object", Value::Object(fields)) => Value::Object(object(fields, schema, depth)),
        ("array", Value::Array(items)) => Value::Array(
            items
                .into_iter()
                .map(|item| arguments(item, &schema["items"], depth + 1))
                .collect(),
        ),
        ("array", Value::String(text)) => match serde_json::from_str::<Value>(&text) {
            Ok(parsed @ Value::Array(_)) => arguments(parsed, schema, depth + 1),
            _ if single_type(&schema["items"]) == Some("string") => {
                Value::Array(vec![Value::String(text)])
            }
            _ => Value::String(text),
        },
        ("array", item @ Value::Object(_)) if single_type(&schema["items"]) == Some("object") => {
            Value::Array(vec![arguments(item, &schema["items"], depth + 1)])
        }
        ("integer", Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .map_or_else(|_| Value::String(text), Value::from),
        ("integer", Value::Number(number)) => Value::Number(whole(number)),
        ("number", Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map_or_else(|| Value::String(text), Value::Number),
        ("boolean", Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(text),
        },
        (_, value) => value,
    }
}

#[allow(clippy::cast_possible_truncation)]
fn whole(number: serde_json::Number) -> serde_json::Number {
    match number.as_f64() {
        Some(value)
            if number.is_f64() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 =>
        {
            serde_json::Number::from(value as i64)
        }
        _ => number,
    }
}

fn object(fields: Map<String, Value>, schema: &Value, depth: usize) -> Map<String, Value> {
    let required = |key: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|keys| keys.iter().any(|item| item == key))
    };
    fields
        .into_iter()
        .filter_map(|(key, value)| {
            let Some(field) = schema["properties"].get(&key) else {
                return Some((key, value));
            };
            if value.is_null() && !required(&key) && single_type(field).is_some() {
                return None;
            }
            let value = arguments(value, field, depth + 1);
            Some((key, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use bh_types::{JsonText, ToolUseBlock};
    use serde_json::{Value, json};

    use super::{arguments, call, unknown};

    fn block(name: &str, args: &Value) -> ToolUseBlock {
        ToolUseBlock {
            call_id: bh_types::ToolCallId::new("repair"),
            name: name.into(),
            arguments: JsonText::new(args.to_string()).unwrap(),
            provider_item_id: None,
        }
    }

    fn repaired(name: &str, args: &Value) -> (String, Value) {
        let mut block = block(name, args);
        call(&mut block, &super::super::tools_for(true));
        let args = serde_json::from_str(block.arguments.as_str()).unwrap();
        (block.name, args)
    }

    #[test]
    fn names_from_other_harnesses_reach_the_matching_tool() {
        assert_eq!(
            repaired("Bash", &json!({"command":"git status"})),
            ("run_shell".into(), json!({"command":"git status"}))
        );
        assert_eq!(
            repaired("Read", &json!({"file_path":"a.txt","limit":"20"})),
            ("read_file".into(), json!({"path":"a.txt","limit":20}))
        );
        assert_eq!(
            repaired(
                "Edit",
                &json!({"filePath":"a.txt","oldString":"a","newString":"b","replaceAll":"false"})
            ),
            (
                "edit_file".into(),
                json!({"path":"a.txt","old_string":"a","new_string":"b","replace_all":false})
            )
        );
        assert_eq!(repaired("TodoWrite", &json!({})).0, "todo_write");
        assert_eq!(repaired("nonsense", &json!({})).0, "nonsense");
    }

    #[test]
    fn an_alias_needs_its_target_in_the_session() {
        let catalog: Vec<_> = super::super::tools_for(true)
            .into_iter()
            .filter(|tool| tool.name != "run_shell")
            .collect();
        let mut block = block("bash", &json!({"command":"dir"}));
        call(&mut block, &catalog);
        assert_eq!(block.name, "bash");
    }

    #[test]
    fn values_are_changed_only_when_the_schema_is_clear() {
        let schema = json!({"type":"object","required":["must"],"properties":{
            "must":{"type":"string"},
            "count":{"type":"integer"},
            "tags":{"type":"array","items":{"type":"string"}},
            "edits":{"type":"array","items":{"type":"object","properties":{"all":{"type":"boolean"}}}},
            "either":{"anyOf":[{"type":"string"},{"type":"integer"}]}
        }});
        assert_eq!(
            arguments(
                json!({"must":null,"count":null,"tags":"one","edits":"[{\"all\":\"true\"}]","either":"5","extra":"1"}),
                &schema,
                0
            ),
            json!({"must":null,"tags":["one"],"edits":[{"all":true}],"either":"5","extra":"1"})
        );
        assert_eq!(
            arguments(json!("{\"must\":\"7\",\"count\":3.0}"), &schema, 0),
            json!({"must":"7","count":3})
        );
        assert_eq!(
            arguments(json!({"count":"many"}), &schema, 0),
            json!({"count":"many"})
        );
    }

    #[test]
    fn an_unknown_tool_gets_close_names() {
        let catalog = super::super::tools_for(true);
        assert!(unknown("read_fille", &catalog).contains("read_file"));
        assert!(unknown("qqqqqqqq", &catalog).contains("tool_search"));
    }
}
