use std::fmt::Write as _;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, clip, each_text, extension, files, fixed, folder,
    is_lock_or_generated, json_data::flatten, limit, name_of, report, small_text, tool,
};
use crate::guard::ToolError;

const SCOPE: &str = "path s Folder or file, default the whole project; glob s Limit to file names; limit i Most rows, default 100";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "project_audit" "unused_dependencies", "Find packages in package.json and Cargo.toml that no project file mentions. Confirm before removing.", SCOPE, Run::Local(dependencies)),
    tool!(Read "project_audit" "versions", "Show the version in every manifest so a release does not leave one behind.", SCOPE, Run::Local(versions)),
    tool!(Read "project_audit" "environment", "Compare the environment variables the code reads with the ones the example file documents.", SCOPE, Run::Local(environment)),
    tool!(Read "project_audit" "routes", "List HTTP routes of Express, Fastify, Flask, FastAPI, Django, Axum, Actix, Spring and Next.js projects.", SCOPE, Run::Local(routes)),
    tool!(Read "project_audit" "translations", "Compare translation JSON files: missing keys, extra keys and placeholders that differ.", "path* s Folder with one JSON file or folder per language; base s Reference file name, default the one with most keys; limit i Most rows, default 100", Run::Local(translations)),
    tool!(Read "project_audit" "accessibility", "Find markup that screen readers and keyboard users cannot use: missing names, labels, alt text and languages.", SCOPE, Run::Local(accessibility)),
    tool!(Read "project_audit" "unused_styles", "Find CSS classes that no markup or script mentions.", SCOPE, Run::Local(styles)),
    tool!(Read "project_audit" "dead_links", "Find relative links in Markdown and HTML that point to missing files.", SCOPE, Run::Local(links)),
    tool!(Read "project_audit" "unused_assets", "Find images, fonts, audio and video files that no project file names.", SCOPE, Run::Local(assets)),
    tool!(Read "project_audit" "dockerfiles", "Check Dockerfiles for unpinned images, root users, cache mistakes and secrets.", SCOPE, Run::Local(dockerfiles)),
    tool!(Read "project_audit" "workflows", "Check GitHub workflows for unpinned actions, broad permissions, script injection and missing timeouts.", SCOPE, Run::Local(workflows)),
    tool!(Read "project_audit" "commands", "List the commands the project defines in package.json, Makefile, justfile, Cargo aliases, composer.json and pyproject.toml.", SCOPE, Run::Local(commands)),
    tool!(Read "project_audit" "stack", "Detect languages, frameworks, package managers, test tools and deployment files from project files.", "", Run::Local(stack)),
];

fn manifests(
    context: &ToolContext<'_>,
    args: &Value,
    wanted: &[&str],
) -> Result<Vec<(String, std::path::PathBuf, String)>, ToolError> {
    Ok(files(context, args)?
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| wanted.iter().any(|item| name == *item))
        })
        .filter_map(|path| {
            let text = small_text(&path)?;
            Some((name_of(context, &path), path, text))
        })
        .collect())
}

fn dependencies(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    for (name, path, text) in manifests(context, args, &["package.json", "Cargo.toml"])? {
        super::check(context)?;
        let cargo = name.ends_with("Cargo.toml");
        let mut wanted: Vec<(String, String)> = Vec::new();
        let scripts;
        if cargo {
            let Ok(manifest) = toml::from_str::<toml::Table>(&text) else {
                continue;
            };
            scripts = String::new();
            for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                for key in manifest
                    .get(section)
                    .and_then(toml::Value::as_table)
                    .into_iter()
                    .flat_map(toml::Table::keys)
                {
                    wanted.push((key.clone(), key.replace('-', "_")));
                }
            }
        } else {
            let Ok(manifest) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            scripts = manifest["scripts"].to_string();
            for section in ["dependencies", "devDependencies"] {
                for key in manifest[section]
                    .as_object()
                    .into_iter()
                    .flat_map(serde_json::Map::keys)
                {
                    if !key.starts_with("@types/") {
                        wanted.push((key.clone(), key.clone()));
                    }
                }
            }
        }
        if wanted.is_empty() {
            continue;
        }
        let base = path.parent().unwrap_or(context.root);
        let scope = serde_json::json!({"path": name_of(context, base)});
        let scope = if scope["path"] == "" {
            serde_json::json!({})
        } else {
            scope
        };
        each_text(context, &scope, |file, other, text| {
            if file == path || is_lock_or_generated(other) || extension(file) == "md" {
                return;
            }
            wanted.retain(|(_, needle)| !text.contains(needle.as_str()));
        })?;
        rows.extend(
            wanted
                .into_iter()
                .filter(|(package, _)| {
                    !scripts.contains(package.rsplit('/').next().unwrap_or(package))
                })
                .map(|(package, _)| format!("{name}: {package}")),
        );
    }
    Ok(report(
        "dependencies without a visible use",
        &rows,
        limit(args, 100)?,
    ))
}

fn versions(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let loose = fixed(r#"(?m)^\s*(?:version|versionName)\s*[:=]?\s*["']?([0-9][\w.+-]*)"#);
    let found = manifests(
        context,
        args,
        &[
            "package.json",
            "Cargo.toml",
            "pyproject.toml",
            "tauri.conf.json",
            "manifest.json",
            "pubspec.yaml",
            "build.gradle",
            "build.gradle.kts",
            "composer.json",
            "setup.cfg",
            "Chart.yaml",
            "plugin.json",
        ],
    )?;
    let mut rows = Vec::new();
    for (name, path, text) in found {
        let version = match extension(&path).as_str() {
            "json" => serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| value["version"].as_str().map(str::to_owned)),
            "toml" => toml::from_str::<toml::Table>(&text).ok().and_then(|value| {
                [
                    &["package"][..],
                    &["workspace", "package"],
                    &["project"],
                    &["tool", "poetry"],
                ]
                .iter()
                .find_map(|keys| {
                    let mut table = &value;
                    for key in *keys {
                        table = table.get(*key)?.as_table()?;
                    }
                    let version = table.get("version")?;
                    Some(
                        version
                            .as_str()
                            .map_or_else(|| "from the workspace".to_owned(), str::to_owned),
                    )
                })
            }),
            _ => loose.captures(&text).map(|found| found[1].to_owned()),
        };
        if let Some(version) = version {
            rows.push(format!("{version}  {name}"));
        }
    }
    let distinct: BTreeSet<&str> = rows
        .iter()
        .filter_map(|row| row.split_once("  ").map(|(version, _)| version))
        .filter(|version| version.starts_with(|c: char| c.is_ascii_digit()))
        .collect();
    let mut text = format!("{} different versions\n", distinct.len());
    text.push_str(&report("manifests", &rows, limit(args, 100)?));
    Ok(text)
}

fn environment(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let used = fixed(
        r#"process\.env\.([A-Z][A-Z0-9_]+)|process\.env\[["']([A-Z][A-Z0-9_]+)|import\.meta\.env\.([A-Z][A-Z0-9_]+)|(?:getenv|environ\.get|environ|env::var|env::var_os|LookupEnv|Getenv|ENV\.fetch|ENV)[(\[]\s*["']([A-Z][A-Z0-9_]+)|(?:env|option_env)!\(\s*"([A-Z][A-Z0-9_]+)"#,
    );
    let mut reads: BTreeMap<String, String> = BTreeMap::new();
    each_text(context, args, |_, name, text| {
        for (index, line) in text.lines().enumerate() {
            for found in used.captures_iter(line) {
                if let Some(key) = found.iter().skip(1).flatten().next() {
                    reads
                        .entry(key.as_str().to_owned())
                        .or_insert_with(|| format!("{name}:{}", index + 1));
                }
            }
        }
    })?;
    let root = super::root(context)?;
    let mut documented = BTreeSet::new();
    let mut source = None;
    for name in [".env.example", ".env.sample", ".env.template", ".env.dist"] {
        if let Some(text) = small_text(&root.join(name)) {
            source = Some(name);
            documented.extend(text.lines().filter_map(|line| {
                let (key, _) = line.trim().trim_start_matches("export ").split_once('=')?;
                (!key.starts_with('#')).then(|| key.trim().to_owned())
            }));
        }
    }
    let mut rows: Vec<String> = reads
        .iter()
        .map(|(key, place)| {
            let state = if documented.contains(key) {
                "documented"
            } else {
                "NOT documented"
            };
            format!("{key} read at {place}, {state}")
        })
        .collect();
    rows.extend(
        documented
            .iter()
            .filter(|key| !reads.contains_key(*key))
            .map(|key| format!("{key} documented but never read")),
    );
    let note = source.map_or_else(
        || "No example environment file in the project root.\n".to_owned(),
        |name| format!("Compared with {name}.\n"),
    );
    Ok(note + &report("environment variables", &rows, limit(args, 100)?))
}

fn routes(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let rules = [
        (r#"\b(?:app|router|server|api|fastify|route[rs]?)\.(get|post|put|patch|delete|all|options|head)\(\s*["'`]([^"'`]+)"#, "js jsx mjs cjs ts tsx mts cts go"),
        (r#"@\w+\.(route|get|post|put|patch|delete|websocket)\(\s*["']([^"']+)"#, "py"),
        (r#"\b(path|re_path)\(\s*r?["']([^"']*)"#, "py"),
        (r#"\.(route)\(\s*"([^"]+)""#, "rs"),
        (r#"#\[(get|post|put|patch|delete|head|route)\(\s*"([^"]+)""#, "rs"),
        (r#"@(Get|Post|Put|Patch|Delete|Request)Mapping\(\s*(?:value\s*=\s*|path\s*=\s*)?"([^"]+)""#, "java kt"),
        (r#"\[Http(Get|Post|Put|Patch|Delete)\(\s*"([^"]+)""#, "cs"),
        (r#"\bRoute::(get|post|put|patch|delete|any)\(\s*["']([^"']+)"#, "php"),
    ]
    .map(|(pattern, kinds)| (fixed(pattern), kinds));
    let handler = fixed(
        r"export\s+(?:async\s+)?(?:function|const)\s+(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\b",
    );
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        let kind = extension(path);
        for (pattern, _) in rules
            .iter()
            .filter(|rule| rule.1.split(' ').any(|k| k == kind))
        {
            for (index, line) in text.lines().enumerate() {
                for found in pattern.captures_iter(line) {
                    rows.push(format!(
                        "{} {}  {name}:{}",
                        found[1].to_ascii_uppercase(),
                        &found[2],
                        index + 1
                    ));
                }
            }
        }
        if path.file_stem().is_some_and(|stem| stem == "route")
            && let Some((_, rest)) = name.split_once("app/")
        {
            let address = rest.rsplit_once('/').map_or("", |(folder, _)| folder);
            for found in handler.captures_iter(text) {
                rows.push(format!("{} /{address}  {name}", &found[1]));
            }
        }
        if let Some((_, rest)) = name.split_once("pages/api/") {
            let address = rest.rsplit_once('.').map_or(rest, |(address, _)| address);
            rows.push(format!("ANY /api/{address}  {name}"));
        }
    })?;
    Ok(report("routes", &rows, limit(args, 100)?))
}

fn translations(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let base = folder(context, args, "path")?;
    let holder = fixed(r"\{\{?\s*[\w.]+\s*\}?\}|%\(\w+\)[sd]|%[sd@]|\$\{?\w+\}?");
    let mut languages: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut unreadable = Vec::new();
    for path in files(context, args)? {
        if extension(&path) != "json" {
            continue;
        }
        let relative = path.strip_prefix(&base).unwrap_or(&path);
        let mut parts: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        let language = parts.remove(0).trim_end_matches(".json").to_owned();
        let Some(value) =
            small_text(&path).and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            unreadable.push(format!("{} is not valid JSON", name_of(context, &path)));
            continue;
        };
        let prefix = parts.join("/");
        for (key, value) in flatten(&value) {
            languages.entry(language.clone()).or_default().insert(
                format!("{prefix}{key}"),
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned),
            );
        }
    }
    let wanted =
        crate::optional_string(args, "base")?.map(|name| name.trim_end_matches(".json").to_owned());
    let reference = wanted
        .or_else(|| {
            languages
                .iter()
                .max_by_key(|(_, keys)| keys.len())
                .map(|(name, _)| name.clone())
        })
        .ok_or_else(|| super::invalid("no translation JSON files in this folder"))?;
    let original = languages
        .get(&reference)
        .ok_or_else(|| super::invalid(format!("there is no language named {reference}")))?;
    let mut rows = unreadable;
    let mut text = format!("Reference {reference} with {} keys\n", original.len());
    let marks = |value: &str| {
        let mut found: Vec<String> = holder
            .find_iter(value)
            .map(|m| m.as_str().replace(' ', ""))
            .collect();
        found.sort();
        found
    };
    for (language, keys) in languages.iter().filter(|(name, _)| **name != reference) {
        let missing = original
            .keys()
            .filter(|key| !keys.contains_key(*key))
            .count();
        let same = original
            .iter()
            .filter(|(key, value)| keys.get(*key) == Some(value))
            .count();
        let _ = writeln!(
            text,
            "{language}: {} keys, {missing} missing, {same} identical to {reference}",
            keys.len()
        );
        for (key, value) in original {
            match keys.get(key) {
                None => rows.push(format!("{language} missing {key}: {}", clip(value))),
                Some(other) if marks(value) != marks(other) => rows.push(format!(
                    "{language} placeholders differ in {key}: {} / {}",
                    clip(value),
                    clip(other)
                )),
                _ => {}
            }
        }
        rows.extend(
            keys.keys()
                .filter(|key| !original.contains_key(*key))
                .map(|key| format!("{language} extra {key}")),
        );
    }
    Ok(text + &report("problems", &rows, limit(args, 100)?))
}

struct Tag {
    name: String,
    attributes: String,
    start: usize,
    end: usize,
}

fn tags(text: &str) -> Vec<Tag> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(step) = text[index..].find('<') {
        let start = index + step;
        let name: String = text[start + 1..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if name.is_empty() {
            index = start + 1;
            continue;
        }
        let mut at = start + 1 + name.len();
        let mut quote = None;
        let mut braces = 0_usize;
        while at < bytes.len() {
            let byte = bytes[at];
            if let Some(open) = quote {
                if byte == open {
                    quote = None;
                }
            } else {
                match byte {
                    b'"' | b'\'' | b'`' => quote = Some(byte),
                    b'{' => braces += 1,
                    b'}' => braces = braces.saturating_sub(1),
                    b'>' if braces == 0 => break,
                    _ => {}
                }
            }
            at += 1;
        }
        let end = at.min(bytes.len());
        found.push(Tag {
            attributes: text
                .get(start + 1 + name.len()..end)
                .unwrap_or_default()
                .to_owned(),
            name,
            start,
            end,
        });
        index = start + 1;
    }
    found
}

fn has(attributes: &str, names: &[&str]) -> bool {
    let lower = attributes.to_ascii_lowercase();
    names.iter().any(|name| {
        lower.match_indices(name).any(|(at, _)| {
            let before = lower[..at].chars().next_back();
            let after = lower[at + name.len()..].chars().next();
            before.is_none_or(|c| c.is_whitespace() || matches!(c, ':' | '@'))
                && after.is_none_or(|c| c == '=' || c.is_whitespace() || c == '/')
        })
    })
}

fn accessibility(context: &ToolContext<'_>, args: &Value) -> Outcome {
    const NAMED: [&str; 3] = ["aria-label", "aria-labelledby", "title"];
    let strip = fixed(r"(?s)<[^>]*>|\s+");
    let positive = fixed(r#"(?i)tabindex\s*=\s*["'{]\s*[1-9]"#);
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        if !matches!(
            extension(path).as_str(),
            "html" | "htm" | "jsx" | "tsx" | "vue" | "svelte" | "astro" | "php"
        ) {
            return;
        }
        for tag in tags(text) {
            let attributes = tag.attributes.as_str();
            let spread = attributes.contains("{...") || attributes.contains("v-bind=");
            let problem = match tag.name.as_str() {
                _ if spread => None,
                "img" if !has(attributes, &["alt", "aria-hidden", "role"]) => {
                    Some("image without alt text")
                }
                "html" if !has(attributes, &["lang"]) => Some("page without a language"),
                "iframe" if !has(attributes, &NAMED) => Some("frame without a title"),
                "input"
                    if !attributes.contains("hidden")
                        && !attributes.contains("submit")
                        && !has(attributes, &NAMED)
                        && !has(attributes, &["id"]) =>
                {
                    let before = &text[..tag.start];
                    let inside = before
                        .rfind("<label")
                        .is_some_and(|open| !before[open..].contains("</label"));
                    (!inside).then_some("input without a label")
                }
                "select" | "textarea" if !has(attributes, &NAMED) && !has(attributes, &["id"]) => {
                    Some("field without a label")
                }
                "button" | "a" if !has(attributes, &NAMED) => {
                    let close = format!("</{}", tag.name);
                    let inner = text[tag.end..]
                        .find(&close)
                        .map_or("", |end| &text[tag.end..tag.end + end]);
                    let words = strip.replace_all(inner.trim_start_matches('>'), "");
                    let pictured = tags(inner).iter().any(|child| {
                        child.name.chars().next().is_some_and(char::is_uppercase)
                            && !child.name.contains("Icon")
                            || has(&child.attributes, &["alt", "aria-label"])
                            || child.attributes.contains("sr-only")
                    });
                    (words.is_empty() && !pictured && !attributes.trim_end().ends_with('/'))
                        .then_some("control without a name")
                }
                "div" | "span" | "li" | "td"
                    if has(attributes, &["onclick", "click", "on:click"])
                        && !has(attributes, &["role"]) =>
                {
                    Some("clickable element the keyboard cannot reach")
                }
                _ if positive.is_match(attributes) => {
                    Some("tab order forced with a positive tabindex")
                }
                _ => None,
            };
            if let Some(problem) = problem {
                let line = text[..tag.start].matches('\n').count() + 1;
                let shown = attributes.split_whitespace().collect::<Vec<_>>().join(" ");
                rows.push(format!(
                    "{name}:{line} {problem}: {}",
                    clip(&format!("<{} {shown}>", tag.name))
                ));
            }
        }
    })?;
    Ok(report("accessibility problems", &rows, limit(args, 100)?))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|word| !word.is_empty())
}

fn styles(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let class = fixed(r"\.(-?[A-Za-z_][\w-]*)");
    let mut defined: BTreeMap<String, String> = BTreeMap::new();
    let mut mentioned: HashSet<String> = HashSet::new();
    each_text(context, args, |path, name, text| {
        if is_lock_or_generated(name) {
            return;
        }
        if matches!(extension(path).as_str(), "css" | "scss" | "less") {
            for (index, line) in text.lines().enumerate() {
                let line = line.trim();
                let selector = match line.split_once('{') {
                    Some((selector, _)) => selector,
                    None if line.ends_with(',') => line,
                    None => continue,
                };
                if selector.starts_with('@') {
                    continue;
                }
                for found in class.captures_iter(selector) {
                    defined
                        .entry(found[1].to_owned())
                        .or_insert_with(|| format!("{name}:{}", index + 1));
                }
            }
        } else {
            mentioned.extend(words(text).map(str::to_owned));
        }
    })?;
    let rows: Vec<String> = defined
        .into_iter()
        .filter(|(name, _)| !mentioned.contains(name))
        .map(|(name, place)| format!(".{name}  {place}"))
        .collect();
    Ok(report(
        "classes nothing mentions (names built at run time are not seen)",
        &rows,
        limit(args, 100)?,
    ))
}

fn links(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let link = fixed(r"\]\(<?([^)\s>#?]+)[^)]*\)");
    let attribute = fixed(r#"(?i)\s(?:src|href)\s*=\s*["']([^"'#?{}$<%]+)"#);
    let mut rows = Vec::new();
    let root = super::root(context)?;
    each_text(context, args, |path, name, text| {
        let link = match extension(path).as_str() {
            "md" | "mdx" | "markdown" => &link,
            "html" | "htm" => &attribute,
            _ => return,
        };
        let mut fenced = false;
        for (index, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
            }
            if fenced {
                continue;
            }
            for found in link.captures_iter(line) {
                let target = &found[1];
                if target.contains("://")
                    || target.starts_with("mailto:")
                    || target.starts_with("data:")
                    || target.starts_with("//")
                    || target.starts_with("javascript:")
                    || target.starts_with("tel:")
                {
                    continue;
                }
                let decoded = urlencoding::decode(target)
                    .map_or_else(|_| target.to_owned(), std::borrow::Cow::into_owned);
                let place = decoded.strip_prefix('/').map_or_else(
                    || path.parent().unwrap_or(&root).join(&decoded),
                    |rest| root.join(rest),
                );
                if !place.exists() {
                    rows.push(format!("{name}:{} {target}", index + 1));
                }
            }
        }
    })?;
    Ok(report("links to missing files", &rows, limit(args, 100)?))
}

fn assets(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut media = Vec::new();
    let mut everything = String::new();
    for path in files(context, args)? {
        super::check(context)?;
        let kind = extension(&path);
        if matches!(
            kind.as_str(),
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "svg"
                | "ico"
                | "avif"
                | "woff"
                | "woff2"
                | "ttf"
                | "otf"
                | "mp3"
                | "wav"
                | "ogg"
                | "mp4"
                | "webm"
        ) {
            media.push(path.clone());
        }
        if !is_lock_or_generated(&name_of(context, &path)) && everything.len() < 64 * 1024 * 1024 {
            everything.push_str(&small_text(&path).unwrap_or_default());
        }
    }
    let mut rows = Vec::new();
    for path in media {
        super::check(context)?;
        let named = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let stem = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mentioned =
            everything.contains(&named) || (stem.len() > 4 && everything.contains(&stem));
        if !mentioned {
            let bytes = path.metadata().map_or(0, |data| data.len());
            rows.push((
                bytes,
                format!("{} ({})", name_of(context, &path), super::size(bytes)),
            ));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let rows: Vec<String> = rows.into_iter().map(|row| row.1).collect();
    Ok(report(
        "asset files nothing names",
        &rows,
        limit(args, 100)?,
    ))
}

fn dockerfiles(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    let secret = fixed(r"(?i)^(ENV|ARG)\s+\w*(password|secret|token|api_?key)\w*[= ]\S+");
    each_text(context, args, |path, name, text| {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        if !(file.starts_with("Dockerfile")
            || file.ends_with(".dockerfile")
            || file == "Containerfile")
        {
            return;
        }
        let mut user = false;
        let mut copied_all = None;
        let mut stages = HashSet::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            let mut add = |problem: &str| {
                rows.push(format!("{name}:{} {problem}: {}", index + 1, clip(line)));
            };
            let upper = line.to_ascii_uppercase();
            if let Some(image) = upper
                .starts_with("FROM ")
                .then(|| {
                    line[5..]
                        .split_whitespace()
                        .find(|part| !part.starts_with("--"))
                })
                .flatten()
            {
                if image != "scratch"
                    && !stages.contains(&image.to_ascii_lowercase())
                    && !image.contains('@')
                    && !image.contains('$')
                    && (image.ends_with(":latest")
                        || !image.rsplit('/').next().unwrap_or(image).contains(':'))
                {
                    add("image without a fixed version");
                }
                if let Some((_, stage)) = line.to_ascii_lowercase().split_once(" as ") {
                    stages.insert(stage.trim().to_owned());
                }
            }
            user |= upper.starts_with("USER ") && !upper.contains("ROOT");
            if upper.starts_with("ADD ") && !line.contains("http") && !line.contains(".tar") {
                add("ADD where COPY is enough");
            }
            if upper.starts_with("COPY . ") {
                copied_all = Some(index);
            }
            if copied_all.is_some()
                && upper.starts_with("RUN ")
                && [
                    "npm ci",
                    "npm install",
                    "pip install",
                    "yarn install",
                    "pnpm install",
                    "bundle install",
                ]
                .iter()
                .any(|command| line.contains(command))
            {
                add(
                    "dependencies installed after copying everything, so every change reinstalls them",
                );
                copied_all = None;
            }
            if line.contains("apt-get install") {
                if !line.contains("-y") {
                    add("apt-get install without -y");
                }
                if !text.contains("rm -rf /var/lib/apt/lists") {
                    add("package lists left in the image");
                }
            }
            if secret.is_match(line) {
                add("secret stored in the image");
            }
        }
        if !user {
            rows.push(format!("{name} runs as root; add a USER line"));
        }
    })?;
    Ok(report("Dockerfile problems", &rows, limit(args, 100)?))
}

fn workflows(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let uses = fixed(r"uses:\s*([^\s@#]+)@([^\s#]+)");
    let injected = fixed(
        r"\$\{\{\s*github\.(event\.(issue|pull_request|comment|review|head_commit)\.[\w.]*(title|body|message|ref|label)|head_ref)",
    );
    let mut rows = Vec::new();
    each_text(context, args, |path, name, text| {
        if !matches!(extension(path).as_str(), "yml" | "yaml")
            || !name.contains(".github/workflows/")
        {
            return;
        }
        for (index, line) in text.lines().enumerate() {
            let place = format!("{name}:{}", index + 1);
            if let Some(found) = uses.captures(line)
                && !(found[2].len() == 40 && found[2].bytes().all(|byte| byte.is_ascii_hexdigit()))
            {
                rows.push(format!(
                    "{place} {} is not pinned to a commit ({})",
                    &found[1], &found[2]
                ));
            }
            if injected.is_match(line) && !line.trim_start().starts_with("if:") {
                rows.push(format!(
                    "{place} text written by outsiders enters the script: {}",
                    clip(line)
                ));
            }
            if line.contains("pull_request_target") {
                rows.push(format!(
                    "{place} pull_request_target gives forks access to secrets"
                ));
            }
            if line.contains("permissions: write-all") {
                rows.push(format!("{place} the token can write everything"));
            }
        }
        if !text.contains("permissions:") {
            rows.push(format!("{name} does not limit token permissions"));
        }
        if !text.contains("timeout-minutes:") {
            rows.push(format!("{name} has no timeout-minutes"));
        }
    })?;
    Ok(report("workflow problems", &rows, limit(args, 100)?))
}

fn commands(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let target = fixed(r"^([A-Za-z0-9][\w.-]*)\s*:([^=]|$)");
    let recipe = fixed(r"^@?([A-Za-z][\w-]*)(\s+[^:=]*)?:([^=]|$)");
    let mut rows = Vec::new();
    for (name, path, text) in manifests(
        context,
        args,
        &[
            "package.json",
            "composer.json",
            "Makefile",
            "justfile",
            "Justfile",
            "config.toml",
            "pyproject.toml",
            "deno.json",
        ],
    )? {
        let file = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match file.as_str() {
            "package.json" | "composer.json" | "deno.json" => {
                let value = serde_json::from_str::<Value>(&text).unwrap_or_default();
                let key = if file == "deno.json" {
                    "tasks"
                } else {
                    "scripts"
                };
                for (command, run) in value[key].as_object().into_iter().flatten() {
                    rows.push(format!(
                        "{name} {command}: {}",
                        clip(
                            run.as_str()
                                .map_or_else(|| run.to_string(), str::to_owned)
                                .as_str()
                        )
                    ));
                }
            }
            "Makefile" => rows.extend(
                text.lines()
                    .filter_map(|line| target.captures(line))
                    .map(|found| format!("{name} make {}", &found[1])),
            ),
            "justfile" | "Justfile" => rows.extend(
                text.lines()
                    .filter_map(|line| recipe.captures(line))
                    .map(|found| format!("{name} just {}", &found[1])),
            ),
            _ => {
                let table = toml::from_str::<toml::Table>(&text).unwrap_or_default();
                let section = if file == "config.toml" {
                    name.contains(".cargo/")
                        .then(|| table.get("alias"))
                        .flatten()
                } else {
                    table
                        .get("project")
                        .and_then(|project| project.get("scripts"))
                };
                for (command, run) in section
                    .and_then(toml::Value::as_table)
                    .into_iter()
                    .flatten()
                {
                    rows.push(format!("{name} {command}: {}", clip(&run.to_string())));
                }
            }
        }
    }
    Ok(report("project commands", &rows, limit(args, 100)?))
}

const MARKERS: [(&str, &str); 38] = [
    ("Cargo.toml", "Rust"),
    ("package.json", "Node.js"),
    ("tsconfig.json", "TypeScript"),
    ("pyproject.toml", "Python"),
    ("requirements.txt", "Python with pip"),
    ("poetry.lock", "Poetry"),
    ("uv.lock", "uv"),
    ("go.mod", "Go"),
    ("pom.xml", "Java with Maven"),
    ("build.gradle", "Gradle"),
    ("build.gradle.kts", "Gradle"),
    ("AndroidManifest.xml", "Android"),
    ("pubspec.yaml", "Flutter or Dart"),
    ("composer.json", "PHP"),
    ("Gemfile", "Ruby"),
    ("mix.exs", "Elixir"),
    ("Package.swift", "Swift"),
    ("CMakeLists.txt", "CMake"),
    ("package-lock.json", "npm"),
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "Yarn"),
    ("bun.lock", "Bun"),
    ("deno.json", "Deno"),
    ("Dockerfile", "Docker"),
    ("docker-compose.yml", "Docker Compose"),
    ("compose.yaml", "Docker Compose"),
    ("Chart.yaml", "Helm"),
    ("vercel.json", "Vercel"),
    ("netlify.toml", "Netlify"),
    ("wrangler.toml", "Cloudflare Workers"),
    ("fly.toml", "Fly.io"),
    ("firebase.json", "Firebase"),
    ("tauri.conf.json", "Tauri"),
    ("project.godot", "Godot"),
    ("turbo.json", "Turborepo"),
    ("nx.json", "Nx"),
    ("schema.prisma", "Prisma"),
    ("Pipfile", "Pipenv"),
];
const PACKAGES: [(&str, &str); 28] = [
    ("next", "Next.js"),
    ("react", "React"),
    ("react-native", "React Native"),
    ("expo", "Expo"),
    ("vue", "Vue"),
    ("nuxt", "Nuxt"),
    ("svelte", "Svelte"),
    ("@angular/core", "Angular"),
    ("astro", "Astro"),
    ("solid-js", "Solid"),
    ("express", "Express"),
    ("fastify", "Fastify"),
    ("@nestjs/core", "NestJS"),
    ("hono", "Hono"),
    ("electron", "Electron"),
    ("vite", "Vite"),
    ("webpack", "webpack"),
    ("tailwindcss", "Tailwind CSS"),
    ("vitest", "Vitest"),
    ("jest", "Jest"),
    ("@playwright/test", "Playwright"),
    ("cypress", "Cypress"),
    ("eslint", "ESLint"),
    ("@biomejs/biome", "Biome"),
    ("drizzle-orm", "Drizzle"),
    ("mongoose", "Mongoose"),
    ("three", "Three.js"),
    ("socket.io", "Socket.IO"),
];
const LIBRARIES: [(&str, &str); 14] = [
    ("django", "Django"),
    ("flask", "Flask"),
    ("fastapi", "FastAPI"),
    ("pytest", "pytest"),
    ("sqlalchemy", "SQLAlchemy"),
    ("torch", "PyTorch"),
    ("pandas", "pandas"),
    ("axum", "Axum"),
    ("actix-web", "Actix Web"),
    ("leptos", "Leptos"),
    ("tauri", "Tauri"),
    ("bevy", "Bevy"),
    ("tokio", "Tokio"),
    ("sqlx", "SQLx"),
];

fn stack(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut found: BTreeMap<&str, String> = BTreeMap::new();
    for path in files(context, args)? {
        let name = name_of(context, &path);
        let file = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        for (_, label) in MARKERS.iter().filter(|(marker, _)| *marker == file) {
            found.entry(label).or_insert_with(|| name.clone());
        }
        if name.starts_with(".github/workflows/") {
            found
                .entry("GitHub Actions")
                .or_insert_with(|| name.clone());
        }
        if file == "package.json"
            && let Some(value) = manifest(&path)
        {
            for (package, label) in PACKAGES {
                if ["dependencies", "devDependencies"]
                    .iter()
                    .any(|section| value[*section].get(package).is_some())
                {
                    found.entry(label).or_insert_with(|| name.clone());
                }
            }
        }
        if matches!(
            file.as_str(),
            "Cargo.toml" | "pyproject.toml" | "requirements.txt"
        ) && let Some(text) = small_text(&path)
        {
            let text = text.to_ascii_lowercase();
            for (library, label) in LIBRARIES {
                if text.lines().any(|line| {
                    let line = line.trim().trim_start_matches(['"', '\'']);
                    line.strip_prefix(library).is_some_and(|rest| {
                        rest.starts_with([' ', '=', '.', '>', '<', '~', '[', '"', '\'', ','])
                            || rest.is_empty()
                    })
                }) {
                    found.entry(label).or_insert_with(|| name.clone());
                }
            }
        }
    }
    let rows: Vec<String> = found
        .iter()
        .map(|(label, place)| format!("{label} ({place})"))
        .collect();
    Ok(report("technologies", &rows, 200))
}

fn manifest(path: &Path) -> Option<Value> {
    serde_json::from_str(&small_text(path)?).ok()
}
