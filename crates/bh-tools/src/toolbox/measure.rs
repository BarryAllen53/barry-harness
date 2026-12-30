use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
};

use serde_json::Value;
use tree_sitter::{Node, Tree};

use super::{
    Entry, Outcome, Run, ToolContext, clip, count, each_text, existing, extension, files, fixed,
    limit, name_of, ranked, read_text, report, small_text, tool,
};
use crate::analysis::parse;

const SCOPE: &str = "path s Folder or file, default the whole project; glob s Limit to file names; limit i Most rows, default 40";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "code_measure" "complexity", "Rank functions by branches, nesting and length to find the ones that are hard to change. Rust, Python, JS and TS.", SCOPE, Run::Local(complexity)),
    tool!(Read "code_measure" "parameters", "Rank functions by number of parameters.", SCOPE, Run::Local(parameters)),
    tool!(Read "code_measure" "languages", "Count files, code, comment and blank lines for each language.", SCOPE, Run::Local(languages)),
    tool!(Read "code_measure" "import_cycles", "Find files that import each other in a circle. JS, TS and Python.", SCOPE, Run::Local(cycles)),
    tool!(Read "code_measure" "test_gaps", "List source files that no test file mentions, largest first.", SCOPE, Run::Local(gaps)),
    tool!(Read "code_measure" "outline", "Outline one source file: every declaration with its line range, without a language server.", "path* s Source file", Run::Local(outline)),
    tool!(Read "code_measure" "exports", "List public functions, types and constants of a file or folder.", SCOPE, Run::Local(exports)),
    tool!(Read "code_measure" "changed_api", "Compare the public declarations of two files, such as an old and a new version.", "path* s New version; other* s Old version", Run::Local(changed_api)),
];

const FUNCTIONS: [&str; 7] = [
    "function_item",
    "function_definition",
    "function_declaration",
    "generator_function_declaration",
    "method_definition",
    "arrow_function",
    "function_expression",
];
const TYPES: [&str; 14] = [
    "struct_item",
    "enum_item",
    "trait_item",
    "impl_item",
    "mod_item",
    "const_item",
    "static_item",
    "type_item",
    "macro_definition",
    "class_definition",
    "class_declaration",
    "interface_declaration",
    "type_alias_declaration",
    "enum_declaration",
];

fn is_branch(kind: &str) -> bool {
    matches!(
        kind,
        "if_expression"
            | "if_statement"
            | "elif_clause"
            | "for_expression"
            | "for_statement"
            | "for_in_statement"
            | "while_expression"
            | "while_statement"
            | "loop_expression"
            | "do_statement"
            | "match_arm"
            | "switch_case"
            | "case_clause"
            | "except_clause"
            | "catch_clause"
            | "conditional_expression"
            | "ternary_expression"
            | "&&"
            | "||"
            | "and"
            | "or"
    )
}

fn nests(kind: &str) -> bool {
    is_branch(kind) && !matches!(kind, "&&" | "||" | "and" | "or" | "elif_clause")
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn find(tree: &Tree, accept: impl Fn(&str) -> bool) -> Vec<(Node<'_>, usize)> {
    let mut found = Vec::new();
    let mut open = vec![(tree.root_node(), 0)];
    while let Some((node, depth)) = open.pop() {
        let taken = accept(node.kind());
        if taken {
            found.push((node, depth));
        }
        for child in children(node).into_iter().rev() {
            open.push((child, depth + usize::from(taken)));
        }
    }
    found
}

fn title<'a>(node: Node<'_>, text: &'a str) -> &'a str {
    node.child_by_field_name("name")
        .or_else(|| node.child_by_field_name("type"))
        .or_else(|| {
            node.parent()
                .filter(|parent| matches!(parent.kind(), "variable_declarator" | "pair"))
                .and_then(|parent| {
                    parent
                        .child_by_field_name("name")
                        .or_else(|| parent.child_by_field_name("key"))
                })
        })
        .map_or("(anonymous)", |name| &text[name.byte_range()])
}

fn span(node: Node<'_>) -> (usize, usize) {
    (node.start_position().row + 1, node.end_position().row + 1)
}

fn each_function(
    context: &ToolContext<'_>,
    args: &Value,
    mut visit: impl FnMut(&str, Node<'_>, &str),
) -> Result<(), crate::guard::ToolError> {
    each_text(context, args, |path, name, text| {
        if let Ok(tree) = parse(path, text) {
            for (node, _) in find(&tree, |kind| FUNCTIONS.contains(&kind)) {
                visit(name, node, text);
            }
        }
    })?;
    Ok(())
}

fn complexity(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    each_function(context, args, |name, function, text| {
        let mut branches = 1;
        let mut deepest = 0;
        let mut open: Vec<(Node<'_>, usize)> = children(function)
            .into_iter()
            .map(|node| (node, 0))
            .collect();
        while let Some((node, depth)) = open.pop() {
            if FUNCTIONS.contains(&node.kind()) {
                continue;
            }
            branches += usize::from(is_branch(node.kind()));
            let depth = depth + usize::from(nests(node.kind()));
            deepest = deepest.max(depth);
            open.extend(children(node).into_iter().map(|child| (child, depth)));
        }
        let (start, end) = span(function);
        rows.push((
            branches,
            format!(
                "{branches} branches, {} lines, nesting {deepest}: {} {name}:{start}",
                end - start + 1,
                title(function, text)
            ),
        ));
    })?;
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let rows: Vec<String> = rows.into_iter().map(|row| row.1).collect();
    Ok(report(
        "functions, most complex first",
        &rows,
        limit(args, 40)?,
    ))
}

fn parameters(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    each_function(context, args, |name, function, text| {
        let total = function
            .child_by_field_name("parameters")
            .map_or(0, |list| list.named_child_count());
        if total > 0 {
            rows.push((
                format!("{} {name}:{}", title(function, text), span(function).0),
                total,
            ));
        }
    })?;
    let rows: Vec<String> = ranked(rows)
        .into_iter()
        .map(|(label, total)| format!("{total} parameters: {label}"))
        .collect();
    Ok(report("functions with parameters", &rows, limit(args, 40)?))
}

fn languages(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut totals: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    each_text(context, args, |path, _, text| {
        let kind = extension(path);
        let kind = if kind.is_empty() {
            "(none)".to_owned()
        } else {
            kind
        };
        let marks: &[&str] = match kind.as_str() {
            "py" | "rb" | "sh" | "ps1" | "yml" | "yaml" | "toml" => &["#"],
            "html" | "xml" | "md" | "svg" => &["<!--"],
            "sql" | "lua" => &["--"],
            _ => &["//", "/*", "*/", "* "],
        };
        let entry = totals.entry(kind).or_default();
        entry[0] += 1;
        for line in text.lines().map(str::trim) {
            if line.is_empty() {
                entry[3] += 1;
            } else if marks.iter().any(|mark| line.starts_with(mark)) {
                entry[2] += 1;
            } else {
                entry[1] += 1;
            }
        }
    })?;
    let mut rows: Vec<_> = totals.into_iter().collect();
    rows.sort_by(|a, b| b.1[1].cmp(&a.1[1]).then_with(|| a.0.cmp(&b.0)));
    let rows: Vec<String> = rows
        .into_iter()
        .map(|(kind, [files, code, comments, blank])| {
            format!("{kind}: {files} files, {code} code, {comments} comment, {blank} blank lines")
        })
        .collect();
    Ok(report("file types", &rows, limit(args, 40)?))
}

fn import_target(from: &Path, raw: &str, root: &Path, known: &HashSet<PathBuf>) -> Option<PathBuf> {
    let python = matches!(extension(from).as_str(), "py" | "pyi");
    let parent = from.parent()?;
    let base = if python {
        let dots = raw.chars().take_while(|c| *c == '.').count();
        let rest = raw[dots..].replace('.', "/");
        let mut start = if dots == 0 {
            root.to_path_buf()
        } else {
            parent.to_path_buf()
        };
        for _ in 1..dots {
            start.pop();
        }
        start.join(rest)
    } else {
        if !raw.starts_with('.') {
            return None;
        }
        let mut target = parent.to_path_buf();
        for part in raw.split('/') {
            match part {
                "." | "" => {}
                ".." => {
                    target.pop();
                }
                name => target.push(name),
            }
        }
        target
    };
    let text = base.to_string_lossy().into_owned();
    let endings: &[&str] = if python {
        &[".py", "/__init__.py"]
    } else {
        &[
            "",
            ".ts",
            ".tsx",
            ".js",
            ".jsx",
            ".mjs",
            ".cjs",
            ".vue",
            ".svelte",
            "/index.ts",
            "/index.tsx",
            "/index.js",
            "/index.jsx",
        ]
    };
    let direct = endings
        .iter()
        .map(|ending| PathBuf::from(format!("{text}{ending}")))
        .find(|path| known.contains(path));
    direct.or_else(|| {
        let stem = text.strip_suffix(".js")?;
        [".ts", ".tsx"]
            .iter()
            .map(|ending| PathBuf::from(format!("{stem}{ending}")))
            .find(|path| known.contains(path))
    })
}

pub(super) fn imports(
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<HashMap<PathBuf, BTreeSet<PathBuf>>, crate::guard::ToolError> {
    let script = fixed(
        r#"(?m)^\s*(?:import|export)\b[^'"`;]*?\bfrom\s*["']([^"']+)["']|^\s*import\s*["']([^"']+)["']|\brequire\(\s*["']([^"']+)["']\s*\)"#,
    );
    let python = fixed(r"(?m)^(?:from\s+([.\w]+)\s+import|import\s+([\w.]+))");
    let root = super::root(context)?;
    let paths: Vec<PathBuf> = files(context, args)?
        .into_iter()
        .map(|path| crate::guard::plain(&path))
        .collect();
    let known: HashSet<PathBuf> = paths.iter().cloned().collect();
    let mut graph: HashMap<PathBuf, BTreeSet<PathBuf>> = HashMap::new();
    for path in &paths {
        super::check(context)?;
        let pattern = match extension(path).as_str() {
            "py" | "pyi" => &python,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" => {
                &script
            }
            _ => continue,
        };
        let Some(text) = small_text(path) else {
            continue;
        };
        let targets = pattern
            .captures_iter(&text)
            .filter_map(|found| found.iter().skip(1).flatten().next().map(|m| m.as_str()))
            .filter_map(|raw| import_target(path, raw, &root, &known))
            .collect();
        graph.insert(path.clone(), targets);
    }
    Ok(graph)
}

fn cycles(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut graph = imports(context, args)?;
    loop {
        let live: HashSet<PathBuf> = graph
            .iter()
            .filter(|(_, targets)| targets.iter().any(|target| graph.contains_key(target)))
            .map(|(path, _)| path.clone())
            .collect();
        if live.len() == graph.len() {
            break;
        }
        graph.retain(|path, _| live.contains(path));
    }
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let mut starts: Vec<&PathBuf> = graph.keys().collect();
    starts.sort();
    for start in starts.into_iter().take(500) {
        super::check(context)?;
        if let Some(circle) = shortest_circle(&graph, start) {
            let mut members = circle.clone();
            members.sort();
            if seen.insert(members) {
                let mut names: Vec<String> =
                    circle.iter().map(|path| name_of(context, path)).collect();
                names.push(name_of(context, start));
                rows.push(names.join(" -> "));
            }
        }
    }
    rows.sort_by_key(String::len);
    Ok(report("import cycles", &rows, limit(args, 40)?))
}

fn shortest_circle(
    graph: &HashMap<PathBuf, BTreeSet<PathBuf>>,
    start: &PathBuf,
) -> Option<Vec<PathBuf>> {
    let mut previous: HashMap<&PathBuf, &PathBuf> = HashMap::new();
    let mut open = VecDeque::from([start]);
    while let Some(path) = open.pop_front() {
        for target in graph.get(path).into_iter().flatten() {
            if target == start {
                let mut circle = vec![path.clone()];
                let mut current = path;
                while let Some(step) = previous.get(current) {
                    circle.push((*step).clone());
                    current = step;
                }
                circle.reverse();
                return Some(circle);
            }
            if graph.contains_key(target) && !previous.contains_key(target) {
                previous.insert(target, path);
                open.push_back(target);
            }
        }
    }
    None
}

fn is_test_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let file = name.rsplit('/').next().unwrap_or(&name);
    file.starts_with("test_")
        || file.contains("_test.")
        || file.contains(".test.")
        || file.contains(".spec.")
        || file.contains("_tests.")
        || file == "tests.rs"
        || name
            .split('/')
            .any(|part| matches!(part, "tests" | "test" | "__tests__" | "spec"))
}

fn gaps(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut words = HashSet::new();
    let mut sources = Vec::new();
    each_text(context, args, |path, name, text| {
        let kind = extension(path);
        if !matches!(
            kind.as_str(),
            "rs" | "py" | "js" | "jsx" | "ts" | "tsx" | "go" | "java" | "kt" | "cs" | "php" | "rb"
        ) {
            return;
        }
        if is_test_name(name) {
            words.extend(
                text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                    .map(str::to_owned),
            );
        } else if !text.contains("#[cfg(test)]") && !name.ends_with(".d.ts") {
            let stem = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            sources.push((name.to_owned(), stem, text.lines().count()));
        }
    })?;
    let rows: Vec<String> = ranked(
        sources
            .into_iter()
            .filter(|(_, stem, _)| !words.contains(stem))
            .map(|(name, _, lines)| (name, lines)),
    )
    .into_iter()
    .map(|(name, lines)| format!("{name} ({lines} lines)"))
    .collect();
    Ok(report(
        "source files no test mentions",
        &rows,
        limit(args, 40)?,
    ))
}

pub(super) fn declarations(
    path: &Path,
    text: &str,
    public: bool,
) -> Result<Vec<(usize, String)>, crate::guard::ToolError> {
    let tree = parse(path, text)?;
    let python = matches!(extension(path).as_str(), "py" | "pyi");
    let rust = extension(path) == "rs";
    let mut rows = Vec::new();
    for (node, depth) in find(&tree, |kind| {
        TYPES.contains(&kind) || (FUNCTIONS.contains(&kind) && kind != "function_expression")
    }) {
        let name = title(node, text);
        if name == "(anonymous)" {
            continue;
        }
        let head = text[node.byte_range()].lines().next().unwrap_or_default();
        if public {
            let shown = if rust {
                head.starts_with("pub")
            } else if python {
                depth == 0 && !name.starts_with('_')
            } else {
                exported(node)
            };
            if !shown {
                continue;
            }
        }
        let head = if node.kind() == "arrow_function" {
            format!("{name} = {head}")
        } else {
            head.to_owned()
        };
        let (start, end) = span(node);
        rows.push((
            depth,
            format!(
                "{start}-{end} {}",
                clip(head.trim_end_matches(['{', ' ', ':']))
            ),
        ));
    }
    Ok(rows)
}

fn exported(node: Node<'_>) -> bool {
    let mut current = node.parent();
    for _ in 0..3 {
        match current {
            Some(parent) if parent.kind() == "export_statement" => return true,
            Some(parent) => current = parent.parent(),
            None => return false,
        }
    }
    false
}

fn outline(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let rows: Vec<String> = declarations(&path, &read_text(&path)?, false)?
        .into_iter()
        .map(|(depth, row)| format!("{}{row}", "  ".repeat(depth.min(8))))
        .collect();
    Ok(report("declarations", &rows, 500))
}

fn exports(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        if let Ok(found) = declarations(path, text, true) {
            rows.extend(found.into_iter().map(|(_, row)| format!("{name}:{row}")));
        }
    })?;
    Ok(report(
        "public declarations",
        &rows,
        count(args, "limit", 200)?.clamp(1, 500),
    ))
}

fn changed_api(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let public = |key| -> Result<BTreeSet<String>, crate::guard::ToolError> {
        let path = existing(context, args, key)?;
        Ok(declarations(&path, &read_text(&path)?, true)?
            .into_iter()
            .filter_map(|(_, row)| row.split_once(' ').map(|(_, head)| head.to_owned()))
            .collect())
    };
    let new = public("path")?;
    let old = public("other")?;
    let mut rows: Vec<String> = old
        .difference(&new)
        .map(|row| format!("removed {row}"))
        .collect();
    rows.extend(new.difference(&old).map(|row| format!("added   {row}")));
    Ok(report("public changes", &rows, 500))
}
