use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    relative, string_arg,
};
use bh_types::ErrorCode;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

fn file(context: &ToolContext<'_>, raw: &str) -> Result<PathBuf, ToolError> {
    let path = resolve(context.root, raw)?;
    crate::ignore_file::refuse(context.root, &path)?;
    if !path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= 2_097_152)
    {
        return Err(invalid("Expected an existing project file up to 2 MiB."));
    }
    Ok(path)
}

fn read(path: &Path) -> Result<String, ToolError> {
    std::fs::read_to_string(path).map_err(|e| invalid(e.to_string()))
}

pub(crate) fn parse(path: &Path, text: &str) -> Result<tree_sitter::Tree, ToolError> {
    let language = match path.extension().and_then(|s| s.to_str()) {
        Some("rs") => tree_sitter_rust::LANGUAGE,
        Some("py" | "pyi") => tree_sitter_python::LANGUAGE,
        Some("js" | "jsx" | "mjs" | "cjs") => tree_sitter_javascript::LANGUAGE,
        Some("ts" | "mts" | "cts") => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        Some("tsx") => tree_sitter_typescript::LANGUAGE_TSX,
        _ => {
            return Err(invalid(
                "Structural analysis supports Rust, Python, JavaScript, TypeScript and TSX.",
            ));
        }
    };
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&language.into())
        .map_err(|e| invalid(e.to_string()))?;
    parser
        .parse(text, None)
        .ok_or_else(|| invalid("Could not parse the file."))
}

fn nodes(tree: &tree_sitter::Tree) -> impl Iterator<Item = tree_sitter::Node<'_>> {
    let mut cursor = tree.walk();
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let node = cursor.node();
        if !cursor.goto_first_child() {
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    done = true;
                    break;
                }
            }
        }
        Some(node)
    })
    .filter(tree_sitter::Node::is_named)
}

fn structural(name: &str, context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = file(context, &string_arg(args, "path")?)?;
    let lock = crate::file_lock(&path);
    let guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = read(&path)?;
    let tree = parse(&path, &text)?;
    if name == "trace_data_flow" {
        return flow(context, &tree, &text, args);
    }
    let kind = string_arg(args, "kind")?;
    let expected = args["text"].as_str();
    let line = args["line"].as_u64();
    let mut matches = Vec::new();
    for node in nodes(&tree) {
        check(context)?;
        if node.kind() == kind
            && line.is_none_or(|l| l == node.start_position().row as u64 + 1)
            && expected.is_none_or(|e| e == &text[node.byte_range()])
        {
            matches.push(node);
            if matches.len() > 100 {
                break;
            }
        }
    }
    if name == "ast_search" {
        let rows=matches.iter().take(100).map(|n|json!({"line":n.start_position().row+1,"end":n.end_position().row+1,"text":text[n.byte_range()].chars().take(300).collect::<String>()})).collect::<Vec<_>>();
        return Ok(json!({"matches":rows,"truncated":matches.len()>100,"parse_errors":tree.root_node().has_error()}).to_string());
    }
    if tree.root_node().has_error() || matches.len() != 1 || expected.is_none() || line.is_none() {
        return Err(invalid(
            "Require a valid tree and one exact node at the requested line.",
        ));
    }
    let mut edited = crate::write::read_for_edit(context, &path, &relative(context.root, &path))?;
    if edited != text {
        return Err(invalid("The file changed while parsing."));
    }
    let replacement = args["replacement"]
        .as_str()
        .ok_or_else(|| invalid("Missing replacement."))?;
    edited.replace_range(
        matches[0].byte_range(),
        &crate::write::match_line_endings(&text, replacement),
    );
    if parse(&path, &edited)?.root_node().has_error() {
        return Err(invalid("Replacement would introduce syntax errors."));
    }
    check(context)?;
    if !crate::write::dry_run(args)? {
        crate::write::store_edit(context, &path, &edited, true)?;
    }
    let dry = crate::write::dry_run(args)?;
    let report =
        json!({"path":relative(context.root,&path),"bytes":edited.len(),"dry_run":dry}).to_string();
    drop(guard);
    if !dry && crate::format::enabled() {
        return Ok(crate::format::after_edit(context, name, args, report));
    }
    Ok(report)
}

fn check(context: &ToolContext<'_>) -> Result<(), ToolError> {
    if context.cancel.is_cancelled() {
        return Err(ToolError::new(ErrorCode::Cancelled, "Analysis cancelled."));
    }
    Ok(())
}

fn flow(
    context: &ToolContext<'_>,
    tree: &tree_sitter::Tree,
    text: &str,
    args: &Value,
) -> Result<String, ToolError> {
    let symbol = string_arg(args, "symbol")?;
    let mut tracked = BTreeSet::from([symbol]);
    let mut rows = Vec::new();
    for node in nodes(tree) {
        check(context)?;
        if !matches!(
            node.kind(),
            "assignment"
                | "assignment_expression"
                | "let_declaration"
                | "variable_declarator"
                | "return_statement"
                | "return_expression"
                | "call"
                | "call_expression"
        ) {
            continue;
        }
        let value = node
            .child_by_field_name("right")
            .or_else(|| node.child_by_field_name("value"))
            .unwrap_or(node);
        if !text[value.byte_range()]
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|s| tracked.contains(s))
        {
            continue;
        }
        if let Some(target) = ["left", "name", "pattern"]
            .iter()
            .find_map(|k| node.child_by_field_name(k))
            && target.kind() == "identifier"
        {
            tracked.insert(text[target.byte_range()].to_owned());
        }
        rows.push(json!({"line":node.start_position().row+1,"kind":node.kind(),"expression":text[node.byte_range()].chars().take(200).collect::<String>()}));
        if rows.len() == 100 {
            break;
        }
    }
    Ok(json!({"scope":"Single-file syntactic candidates, without scope or alias resolution","steps":rows,"limit_reached":rows.len()==100}).to_string())
}

fn findings(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let items = args["findings"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 50)
        .ok_or_else(|| invalid("Provide 1 to 50 findings."))?;
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for item in items {
        check(context)?;
        let raw = string_arg(item, "path")?;
        let line = item["line"]
            .as_u64()
            .and_then(|l| usize::try_from(l).ok())
            .filter(|l| *l > 0)
            .ok_or_else(|| invalid("Invalid line."))?;
        let evidence = string_arg(item, "evidence")?;
        if evidence.trim().is_empty() {
            return Err(invalid("An exact source excerpt is required."));
        }
        if !seen.insert((raw.clone(), line, evidence.clone())) {
            continue;
        }
        let text = read(&file(context, &raw)?)?;
        let source = text.lines().nth(line - 1);
        rows.push(json!({"path":raw,"line":line,"source_matches":source.is_some_and(|s|s.contains(&evidence)),"actual":source.map(|s|s.chars().take(300).collect::<String>())}));
    }
    Ok(
        json!({"scope":"Source evidence only. Reproduce behavior separately.","findings":rows})
            .to_string(),
    )
}

fn lines(args: &Value, key: &str) -> Result<BTreeSet<String>, ToolError> {
    Ok(args[key]
        .as_str()
        .ok_or_else(|| invalid(format!("Expected text for {key}")))?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect())
}

fn median(args: &Value, key: &str) -> Result<f64, ToolError> {
    let values = args[key]
        .as_array()
        .filter(|a| (1..=10000).contains(&a.len()))
        .ok_or_else(|| invalid("Provide 1 to 10000 samples per series."))?;
    let mut samples = values
        .iter()
        .map(|v| {
            v.as_f64()
                .filter(|x| *x >= 0.0 && x.is_finite())
                .ok_or_else(|| invalid("Expected nonnegative finite durations."))
        })
        .collect::<Result<Vec<_>, _>>()?;
    samples.sort_by(f64::total_cmp);
    Ok(f64::midpoint(
        samples[(samples.len() - 1) / 2],
        samples[samples.len() / 2],
    ))
}

pub(crate) fn run(
    name: &str,
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<String, ToolError> {
    check(context)?;
    match name {
        "ast_search" | "ast_replace" | "trace_data_flow" => structural(name, context, args),
        "verify_findings" => findings(context, args),
        "benchmark_compare" => {
            let before = median(args, "before")?;
            let after = median(args, "after")?;
            Ok(json!({"before_median_ms":before,"after_median_ms":after,"delta_ms":after-before,"change_percent":(before>0.0).then(||100.0*(after/before-1.0))}).to_string())
        }
        "diagnostics_diff" => {
            let old = lines(args, "before")?;
            let new = lines(args, "after")?;
            Ok(json!({"introduced":new.difference(&old).collect::<Vec<_>>(),"resolved":old.difference(&new).collect::<Vec<_>>(),"unchanged":new.intersection(&old).count()}).to_string())
        }
        "coverage_diff" => coverage(context, args),
        "api_contract_check" => contracts(context, args),
        _ => crate::repo_map::analyze(name, context, args),
    }
}

fn coverage(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = file(context, &string_arg(args, "path")?)?;
    let wanted = args["lines"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 10000)
        .ok_or_else(|| invalid("Specify 1 to 10000 changed lines."))?;
    let mut counts: HashMap<u64, u64> = HashMap::new();
    let mut active = false;
    for line in read(&file(context, &string_arg(args, "report")?)?)?.lines() {
        check(context)?;
        if let Some(source) = line.strip_prefix("SF:") {
            active = resolve(context.root, source).is_ok_and(|p| p == path);
        } else if line == "end_of_record" {
            active = false;
        } else if active && let Some(entry) = line.strip_prefix("DA:") {
            let mut values = entry.split(',');
            let mut next = || {
                values
                    .next()
                    .and_then(|n| n.parse::<u64>().ok())
                    .ok_or_else(|| invalid("Invalid LCOV line record."))
            };
            let line = next()?;
            let hits = next()?;
            counts
                .entry(line)
                .and_modify(|n| *n = (*n).max(hits))
                .or_insert(hits);
        }
    }
    if counts.is_empty() {
        return Err(invalid(
            "No line coverage for this file in the LCOV report.",
        ));
    }
    let mut covered = BTreeSet::new();
    let mut missed = BTreeSet::new();
    let mut unknown = BTreeSet::new();
    for item in wanted {
        let line = item
            .as_u64()
            .filter(|l| *l > 0)
            .ok_or_else(|| invalid("Expected positive line numbers."))?;
        match counts.get(&line) {
            Some(0) => &mut missed,
            Some(_) => &mut covered,
            None => &mut unknown,
        }
        .insert(line);
    }
    Ok(json!({"covered":covered,"uncovered":missed,"not_instrumented":unknown}).to_string())
}

fn contracts(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let load = |key| -> Result<Value, ToolError> {
        let text = read(&file(context, &string_arg(args, key)?)?)?;
        let doc: Value = serde_json::from_str(&text).map_err(|e| invalid(e.to_string()))?;
        if !doc["paths"].is_object()
            || !doc["openapi"].as_str().is_some_and(|s| s.starts_with("3."))
        {
            return Err(invalid("Expected an OpenAPI 3 JSON document."));
        }
        Ok(doc)
    };
    let before = load("before")?;
    let after = load("after")?;
    let mut changes = Vec::new();
    for (path, entry) in before["paths"]
        .as_object()
        .ok_or_else(|| invalid("Missing paths."))?
    {
        check(context)?;
        for method in [
            "get", "post", "put", "patch", "delete", "options", "head", "trace",
        ] {
            let old = &entry[method];
            if old.is_null() {
                continue;
            }
            let new = &after["paths"][path][method];
            if new.is_null() {
                changes.push(format!("Removed {method} {path}"));
                continue;
            }
            for field in ["parameters", "requestBody", "responses", "security"] {
                if old[field] != new[field] {
                    changes.push(format!("Changed {field} on {method} {path}"));
                }
            }
        }
        if entry["parameters"] != after["paths"][path]["parameters"] {
            changes.push(format!("Changed parameters on {path}"));
        }
    }
    if let Some(schemas) = before
        .pointer("/components/schemas")
        .and_then(Value::as_object)
    {
        for (name, schema) in schemas {
            if schema != &after["components"]["schemas"][name] {
                changes.push(format!("Changed or removed schema {name}"));
            }
        }
    }
    Ok(json!({"scope":"OpenAPI 3 operation and schema changes requiring compatibility review","count":changes.len(),"changes":changes.iter().take(200).collect::<Vec<_>>()}).to_string())
}
