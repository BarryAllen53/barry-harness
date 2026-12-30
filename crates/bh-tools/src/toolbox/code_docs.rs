use std::fmt::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, change, clip, count, each_text, existing, extension, failed,
    fixed, invalid, limit, measure, name_of, openapi, read_text, report, small_text, tool,
};
use crate::{guard::ToolError, optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "code_measure" "coverage_map", "Turn an LCOV report into a map: covered share per folder and file, or the untested line ranges of one file.", "report* s LCOV file such as lcov.info or coverage/lcov.info; file s Show the untested lines of this file; limit i Most rows, default 40", Run::Local(coverage_map)),
    tool!(Read "code_docs" "diagram", "Draw how folders depend on each other as a Mermaid diagram, from the imports in Rust, JS, TS and Python.", "path s Folder, default the whole project; glob s Limit to file names; depth i Folder levels to show, default 2; limit i Most arrows, default 80", Run::Local(diagram)),
    tool!(Write "code_docs" "api", "Write a Markdown reference of the public functions, types and constants with their comments.", "path s Source file or folder, default the whole project; glob s Limit to file names; to* s New Markdown file", Run::Local(api)),
    tool!(Write "code_docs" "openapi_client", "Write a typed client from an OpenAPI 3 description in JSON or YAML. The client needs no extra packages.", "path* s OpenAPI file; language* typescript|python Language; to* s New source file", Run::Local(client)),
];

#[derive(Default)]
struct Covered {
    lines: BTreeMap<usize, u64>,
}

impl Covered {
    fn hit(&self) -> usize {
        self.lines.values().filter(|hits| **hits > 0).count()
    }
}

fn lcov(context: &ToolContext<'_>, text: &str) -> BTreeMap<String, Covered> {
    let root = crate::guard::plain(context.root)
        .to_string_lossy()
        .replace('\\', "/");
    let mut files: BTreeMap<String, Covered> = BTreeMap::new();
    let mut current = None;
    for line in text.lines().map(str::trim) {
        if let Some(source) = line.strip_prefix("SF:") {
            let source = source.replace('\\', "/");
            let inside = source
                .get(..root.len())
                .filter(|head| head.eq_ignore_ascii_case(&root))
                .map(|_| source[root.len()..].trim_start_matches('/').to_owned());
            let name = inside.unwrap_or(source);
            current = Some(name.trim_start_matches("./").to_owned());
        } else if line == "end_of_record" {
            current = None;
        } else if let (Some(name), Some(entry)) = (&current, line.strip_prefix("DA:")) {
            let mut parts = entry.split(',');
            let number = parts.next().and_then(|part| part.parse().ok());
            let hits = parts.next().and_then(|part| part.parse().ok());
            if let (Some(number), Some(hits)) = (number, hits) {
                let kept: &mut u64 = files
                    .entry(name.clone())
                    .or_default()
                    .lines
                    .entry(number)
                    .or_default();
                *kept = (*kept).max(hits);
            }
        }
    }
    files
}

fn share(hit: usize, all: usize) -> String {
    format!("{}%", hit * 100 / all.max(1))
}

fn untested(covered: &Covered) -> Vec<String> {
    let mut rows = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    for (line, hits) in &covered.lines {
        if *hits == 0 {
            open = Some(open.map_or((*line, *line), |(start, _)| (start, *line)));
        } else if let Some((start, end)) = open.take() {
            rows.push(format!("{start}-{end}"));
        }
    }
    if let Some((start, end)) = open {
        rows.push(format!("{start}-{end}"));
    }
    rows
}

fn coverage_map(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let files = lcov(context, &read_text(&existing(context, args, "report")?)?);
    if files.is_empty() {
        return Err(invalid("the report holds no LCOV line records"));
    }
    let most = limit(args, 40)?;
    if let Some(wanted) = optional_string(args, "file")? {
        let wanted = wanted.replace('\\', "/");
        let (name, covered) = files
            .iter()
            .find(|(name, _)| **name == wanted || name.ends_with(&format!("/{wanted}")))
            .ok_or_else(|| invalid(format!("{wanted} is not in the report")))?;
        return Ok(format!(
            "{name}: {} of {} lines tested, {}\n{}",
            covered.hit(),
            covered.lines.len(),
            share(covered.hit(), covered.lines.len()),
            report("untested line ranges", &untested(covered), most)
        ));
    }
    let mut folders: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut rows = Vec::new();
    let mut total = (0, 0);
    for (name, covered) in &files {
        let (hit, all) = (covered.hit(), covered.lines.len());
        let folder = name.rsplit_once('/').map_or(".", |(folder, _)| folder);
        let sum = folders.entry(folder).or_default();
        *sum = (sum.0 + hit, sum.1 + all);
        total = (total.0 + hit, total.1 + all);
        rows.push((
            all - hit,
            format!("{} {name}, {} lines untested", share(hit, all), all - hit),
        ));
    }
    rows.sort_by_key(|(missing, _)| std::cmp::Reverse(*missing));
    let rows: Vec<String> = rows.into_iter().map(|(_, row)| row).collect();
    let mut folders: Vec<_> = folders.into_iter().collect();
    folders.sort_by_key(|(_, (hit, all))| std::cmp::Reverse(all - hit));
    let folders: Vec<String> = folders
        .into_iter()
        .map(|(name, (hit, all))| {
            format!("{} {name}, {} lines untested", share(hit, all), all - hit)
        })
        .collect();
    Ok(format!(
        "{} of {} lines tested, {}\n\n{}\n\n{}",
        total.0,
        total.1,
        share(total.0, total.1),
        report("folders, most untested first", &folders, most),
        report("files, most untested first", &rows, most)
    ))
}

fn place(name: &str, depth: usize) -> String {
    let parts: Vec<&str> = name.split('/').collect();
    let shown = parts.len().saturating_sub(1).min(depth);
    if shown == 0 {
        name.to_owned()
    } else {
        parts[..shown].join("/")
    }
}

fn crates(context: &ToolContext<'_>, args: &Value) -> Result<HashMap<String, String>, ToolError> {
    Ok(super::files(context, args)?
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "Cargo.toml"))
        .filter_map(|path| {
            let table: toml::Table = toml::from_str(&small_text(&path)?).ok()?;
            let name = table.get("package")?.get("name")?.as_str()?;
            let folder = name_of(context, path.parent()?);
            Some((name.replace('-', "_"), folder))
        })
        .collect())
}

fn rust_links(
    context: &ToolContext<'_>,
    args: &Value,
    links: &mut BTreeMap<(String, String), usize>,
    depth: usize,
) -> Result<(), ToolError> {
    let known = crates(context, args)?;
    if known.is_empty() {
        return Ok(());
    }
    let word = fixed(r"\b([a-z_][a-z0-9_]*)::([a-z_][a-z0-9_]*)?");
    let folders: BTreeSet<&String> = known.values().collect();
    each_text(context, args, |path, name, text| {
        if extension(path) != "rs" {
            return;
        }
        let home = folders
            .iter()
            .filter(|folder| folder.is_empty() || name.starts_with(&format!("{folder}/")))
            .max_by_key(|folder| folder.len());
        let mut seen = BTreeSet::new();
        for found in word.captures_iter(text) {
            let target = if &found[1] == "crate" {
                let (Some(home), Some(module)) = (home, found.get(2)) else {
                    continue;
                };
                let base = if home.is_empty() {
                    "src".to_owned()
                } else {
                    format!("{home}/src")
                };
                let file = format!("{base}/{}.rs", module.as_str());
                let inner = format!("{base}/{}/mod.rs", module.as_str());
                if context.root.join(&file).is_file() {
                    file
                } else if context.root.join(&inner).is_file() {
                    inner
                } else {
                    continue;
                }
            } else if let Some(folder) = known.get(&found[1]) {
                format!("{folder}/src/lib.rs")
            } else {
                continue;
            };
            seen.insert(place(&target, depth));
        }
        let from = place(name, depth);
        for to in seen {
            if to != from {
                *links.entry((from.clone(), to)).or_default() += 1;
            }
        }
    })?;
    Ok(())
}

fn diagram(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let depth = count(args, "depth", 2)?.clamp(1, 8);
    let mut links: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (from, targets) in measure::imports(context, args)? {
        let from = place(&name_of(context, &from), depth);
        let places: BTreeSet<String> = targets
            .iter()
            .map(|target| place(&name_of(context, target), depth))
            .filter(|to| *to != from)
            .collect();
        for to in places {
            *links.entry((from.clone(), to)).or_default() += 1;
        }
    }
    rust_links(context, args, &mut links, depth)?;
    if links.is_empty() {
        return Ok(
            "No imports between folders were found. A larger depth may show more.".to_owned(),
        );
    }
    let mut rows: Vec<((String, String), usize)> = links.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let most = limit(args, 80)?;
    let left_out = rows.len().saturating_sub(most);
    rows.truncate(most);
    let names: BTreeSet<&String> = rows.iter().flat_map(|((from, to), _)| [from, to]).collect();
    let ids: HashMap<&String, usize> = names
        .iter()
        .enumerate()
        .map(|(id, name)| (*name, id))
        .collect();
    let mut text = "```mermaid\nflowchart LR\n".to_owned();
    for name in &names {
        let _ = writeln!(text, "  n{}[\"{}\"]", ids[name], name.replace('"', "'"));
    }
    for ((from, to), files) in &rows {
        let _ = writeln!(text, "  n{} -->|{files}| n{}", ids[from], ids[to]);
    }
    text.push_str("```\nThe number on an arrow is how many files use the other side.");
    if left_out > 0 {
        let _ = write!(text, " {left_out} weaker arrows were left out.");
    }
    Ok(text)
}

fn comment(lines: &[&str], start: usize, python: bool) -> String {
    if python {
        let body = lines[start.min(lines.len())..]
            .iter()
            .skip_while(|line| !line.trim_end().ends_with(':'))
            .skip(1)
            .map(|line| line.trim())
            .find(|line| !line.is_empty());
        let Some(first) = body.filter(|line| line.starts_with("\"\"\"") || line.starts_with("'''"))
        else {
            return String::new();
        };
        let mark = &first[..3];
        let at = lines[start..]
            .iter()
            .position(|line| line.trim() == first)
            .unwrap_or_default();
        let whole = lines[start + at..].join("\n");
        let inner = whole.split_once(mark).map_or("", |(_, rest)| rest);
        return inner
            .split(mark)
            .next()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned();
    }
    let mut found: Vec<String> = lines[..start.min(lines.len())]
        .iter()
        .rev()
        .map(|line| line.trim())
        .skip_while(|line| line.starts_with("#[") || line.starts_with('@'))
        .take_while(|line| {
            line.starts_with("//") || line.starts_with('*') || line.starts_with("/*")
        })
        .map(|line| {
            line.trim_start_matches(['/', '*', '!'])
                .trim_end_matches("*/")
                .trim()
                .to_owned()
        })
        .collect();
    found.reverse();
    found.join("\n").trim().to_owned()
}

fn api_section(path: &Path, name: &str, text: &str) -> Option<String> {
    let found = measure::declarations(path, text, true).ok()?;
    if found.is_empty() {
        return None;
    }
    let python = matches!(extension(path).as_str(), "py" | "pyi");
    let language = match extension(path).as_str() {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        _ => "javascript",
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut section = format!("## {name}\n");
    for (_, row) in found {
        let (range, head) = row.split_once(' ')?;
        let start: usize = range.split('-').next()?.parse().ok()?;
        let about = comment(&lines, start.saturating_sub(1), python);
        let _ = write!(section, "\n```{language}\n{head}\n```\n");
        if !about.is_empty() {
            let _ = write!(section, "\n{about}\n");
        }
    }
    Some(section)
}

fn store(context: &ToolContext<'_>, args: &Value, text: &str) -> Result<String, ToolError> {
    let to = change::fresh(context, args, false)?;
    crate::syntax::check(&to, text)?;
    std::fs::write(&to, text).map_err(|error| failed(error.to_string()))?;
    crate::cache::invalidate(&to);
    Ok(name_of(context, &to))
}

fn api(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut sections = Vec::new();
    each_text(context, args, |path, name, text| {
        sections.extend(api_section(path, name, text));
    })?;
    if sections.is_empty() {
        return Err(invalid(
            "no public declarations in Rust, Python, JS or TS files were found there",
        ));
    }
    let text = format!("# API reference\n\n{}", sections.join("\n"));
    let name = store(context, args, &text)?;
    Ok(format!("Wrote {name} with {} source files", sections.len()))
}

fn client(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let text = read_text(&path)?;
    let document: Value = if extension(&path) == "json" {
        serde_json::from_str(&text).map_err(|error| invalid(clip(&error.to_string())))?
    } else {
        serde_yaml_ng::from_str(&text).map_err(|error| invalid(clip(&error.to_string())))?
    };
    let (text, count) = openapi::client(&document, &string_arg(args, "language")?)?;
    let name = store(context, args, &text)?;
    Ok(format!("Wrote {name} with {count} requests"))
}

#[cfg(test)]
mod tests {
    use super::{comment, place};

    #[test]
    fn folders_are_cut_to_the_wanted_depth() {
        assert_eq!(place("a/b/c/d.rs", 2), "a/b");
        assert_eq!(place("a/d.rs", 2), "a");
        assert_eq!(place("d.rs", 2), "d.rs");
    }

    #[test]
    fn comments_are_found_above_or_inside_a_declaration() {
        let rust = ["/// Adds.", "/// Twice.", "#[must_use]", "pub fn add() {}"];
        assert_eq!(comment(&rust, 3, false), "Adds.\nTwice.");
        let python = [
            "def add(",
            "    a,",
            "):",
            "    \"\"\"Adds.",
            "    More.\"\"\"",
            "    return a",
        ];
        assert_eq!(comment(&python, 0, true), "Adds.\nMore.");
        assert_eq!(comment(&["def a():", "    return 1"], 0, true), "");
    }
}
