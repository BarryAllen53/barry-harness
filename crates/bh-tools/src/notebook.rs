use serde_json::{Value, json};

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    relative, string_arg,
};

pub fn run(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = resolve(context.root, &string_arg(args, "path")?)?;
    let name = relative(context.root, &path);
    let action = string_arg(args, "action")?;
    let cell = args
        .get("cell")
        .and_then(crate::lenient_u64)
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| {
            ToolError::new(
                bh_types::ErrorCode::ToolInvalidInput,
                "cell must be a whole number (0 is the first cell)",
            )
        })?;
    let _guard = crate::file_lock(&path)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = crate::write::read_for_edit(context, &path, &name)?;
    let mut notebook: Value = serde_json::from_str(&text).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!("{name} is not a readable notebook: {error}"),
        )
    })?;
    let needs_id = notebook["nbformat"].as_u64() == Some(4)
        && notebook["nbformat_minor"]
            .as_u64()
            .is_some_and(|minor| minor >= 5);
    let Some(cells) = notebook.get_mut("cells").and_then(Value::as_array_mut) else {
        return Err(ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!("{name} has no cells list"),
        ));
    };
    match action.as_str() {
        "replace" => {
            let Some(target) = cells.get_mut(cell) else {
                return Err(out_of_range(&name, cell, cells.len()));
            };
            let source = source_lines(&string_arg(args, "source")?);
            if !target.is_object() {
                return Err(ToolError::new(
                    bh_types::ErrorCode::ToolInvalidInput,
                    format!("{name}: cell {cell} must be a JSON object"),
                ));
            }
            set_source(target, &source);
            clear_outputs(target);
        }
        "insert" => {
            if cell > cells.len() {
                return Err(out_of_range(&name, cell, cells.len()));
            }
            let cell_type = string_arg(args, "cell_type").unwrap_or_else(|_| "code".to_owned());
            if !matches!(cell_type.as_str(), "code" | "markdown" | "raw") {
                return Err(ToolError::new(
                    bh_types::ErrorCode::ToolInvalidInput,
                    "cell_type must be code, markdown or raw",
                ));
            }
            let source = source_lines(&string_arg(args, "source")?);
            let mut fresh = json!({
                "cell_type": cell_type,
                "metadata": {},
                "source": source,
            });
            if needs_id {
                let ids: std::collections::HashSet<_> = cells
                    .iter()
                    .filter_map(|existing| existing["id"].as_str())
                    .collect();
                let mut index = cells.len();
                while ids.contains(format!("cell-{index}").as_str()) {
                    index += 1;
                }
                fresh["id"] = Value::String(format!("cell-{index}"));
            }
            if cell_type == "code" {
                fresh["execution_count"] = Value::Null;
                fresh["outputs"] = json!([]);
            }
            cells.insert(cell, fresh);
        }
        "delete" => {
            if cell >= cells.len() {
                return Err(out_of_range(&name, cell, cells.len()));
            }
            cells.remove(cell);
        }
        other => {
            return Err(ToolError::new(
                bh_types::ErrorCode::ToolInvalidInput,
                format!("the notebook action must be replace, insert or delete, not {other}"),
            ));
        }
    }
    let cells = cells.len();
    let pretty = serde_json::to_string_pretty(&notebook).map_err(|error| {
        ToolError::new(
            bh_types::ErrorCode::Internal,
            format!("the notebook could not be written: {error}"),
        )
    })?;
    let mut document = pretty;
    document.push('\n');
    crate::write::atomic_write(&path, &document)?;
    crate::note_write(context.scope, &path, &document);
    crate::cache::invalidate(&path);
    Ok(format!(
        "{name}: {action} at cell {cell}; the notebook now has {cells} cells."
    ))
}

fn source_lines(source: &str) -> Vec<String> {
    let lines: Vec<String> = source.split_inclusive('\n').map(str::to_owned).collect();
    if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    }
}

fn set_source(cell: &mut Value, source: &[String]) {
    cell["source"] = json!(source);
}

fn clear_outputs(cell: &mut Value) {
    if cell.get("cell_type").and_then(Value::as_str) == Some("code") {
        cell["execution_count"] = Value::Null;
        cell["outputs"] = json!([]);
    }
}

fn out_of_range(name: &str, cell: usize, len: usize) -> ToolError {
    ToolError::new(
        bh_types::ErrorCode::ToolInvalidInput,
        format!("{name} has {len} cells, so cell {cell} is out of range"),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{clear_outputs, source_lines};

    #[test]
    fn a_source_becomes_nbformat_lines() {
        assert_eq!(source_lines("a\nb\n"), vec!["a\n", "b\n"]);
        assert_eq!(source_lines("a\nb"), vec!["a\n", "b"]);
        assert_eq!(source_lines(""), vec![""]);
    }

    #[test]
    fn replacing_a_code_cell_clears_its_outputs() {
        let mut cell = json!({
            "cell_type": "code",
            "source": ["old"],
            "execution_count": 3,
            "outputs": [{"output_type": "stream"}],
        });
        clear_outputs(&mut cell);
        assert_eq!(cell["execution_count"], json!(null));
        assert_eq!(cell["outputs"], json!([]));
    }
}
