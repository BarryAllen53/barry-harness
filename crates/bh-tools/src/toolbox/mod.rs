use std::fmt::Write as _;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use bh_types::{ErrorCode, ToolOrigin, ToolSpec, ipc::ToolPreview};
use serde_json::{Map, Value, json, value::RawValue};

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    number_arg, optional_string, string_arg,
    walk::{Hidden, Options, is_file, walk},
};

mod audit;
mod calc;
mod calendar;
mod change;
mod code_docs;
mod conflicts;
mod database;
mod devices;
mod figures;
mod files;
mod history;
mod json_data;
mod launch;
mod logs;
mod measure;
mod mysql;
mod net;
mod office;
mod openapi;
mod packages;
mod pdf;
mod peek;
mod programs;
mod recorder;
mod scan;
mod system;
mod tables;
mod text;
mod web_checks;

const MAX_FILES: usize = 20_000;
const MAX_SCANNED_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ROWS: usize = 500;
const LINE_CHARS: usize = 180;

type Outcome = Result<String, ToolError>;
type Handler = fn(&ToolContext<'_>, &Value) -> Outcome;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    Read,
    Write,
    Ask,
}

enum Run {
    Local(Handler),
    Git {
        build: fn(&ToolContext<'_>, &Value) -> Result<Vec<String>, ToolError>,
        accepts: i32,
        show: fn(&str, &Value) -> String,
    },
    Web,
    Postgres,
    Live,
}

struct Entry {
    name: &'static str,
    group: &'static str,
    action: &'static str,
    about: &'static str,
    fields: &'static str,
    effect: Effect,
    run: Run,
}

macro_rules! tool {
    ($effect:ident $group:literal $action:literal, $about:literal, $fields:expr, $run:expr) => {
        $crate::toolbox::Entry {
            name: concat!($group, "_", $action),
            group: $group,
            action: $action,
            about: $about,
            fields: $fields,
            effect: $crate::toolbox::Effect::$effect,
            run: $run,
        }
    };
}
use tool;

const MODULES: [&[Entry]; 23] = [
    scan::TOOLS,
    measure::TOOLS,
    audit::TOOLS,
    history::TOOLS,
    files::TOOLS,
    peek::TOOLS,
    change::TOOLS,
    tables::TOOLS,
    json_data::TOOLS,
    logs::TOOLS,
    text::TOOLS,
    calc::TOOLS,
    net::TOOLS,
    system::TOOLS,
    database::TOOLS,
    code_docs::TOOLS,
    conflicts::TOOLS,
    programs::TOOLS,
    devices::TOOLS,
    office::TOOLS,
    figures::TOOLS,
    web_checks::TOOLS,
    recorder::TOOLS,
];

static BY_NAME: LazyLock<HashMap<&'static str, &'static Entry>> = LazyLock::new(|| {
    entries()
        .chain(packages::TOOLS)
        .map(|entry| (entry.name, entry))
        .collect()
});

fn entries() -> impl Iterator<Item = &'static Entry> {
    MODULES.iter().flat_map(|module| module.iter())
}

fn all() -> impl Iterator<Item = &'static Entry> {
    entries().chain(packages::TOOLS)
}

pub fn routes() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    all().map(|entry| (entry.group, entry.action, entry.name))
}

pub(crate) fn contains(name: &str) -> bool {
    BY_NAME.contains_key(name)
}

pub(crate) fn is_read_only(name: &str) -> bool {
    BY_NAME
        .get(name)
        .is_some_and(|entry| entry.effect == Effect::Read)
}

pub fn written_paths(name: &str, args: &Value) -> Vec<String> {
    let Some(entry) = BY_NAME
        .get(name)
        .filter(|entry| entry.effect != Effect::Read)
    else {
        return Vec::new();
    };
    let mut paths: Vec<String> = args["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect();
    let keys: &[&str] = match name {
        "file_change_move" => &["path", "to"],
        "web_inspect_save_request" => return vec![web_checks::SAVED.to_owned()],
        _ if entry.fields.contains("to* s ") => {
            paths.clear();
            &["to"]
        }
        _ if entry.effect == Effect::Ask => return Vec::new(),
        _ => &["path"],
    };
    paths.extend(
        keys.iter()
            .filter_map(|key| args[*key].as_str().map(str::to_owned)),
    );
    paths
}

pub fn named_places(name: &str, args: &Value) -> Option<String> {
    const KEYS: [&str; 8] = [
        "path", "paths", "other", "to", "file", "schema", "url", "host",
    ];
    contains(name).then(|| {
        KEYS.iter()
            .flat_map(|key| strings(args, key))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

pub(crate) fn preview(name: &str, args: &Value, root: &Path) -> Option<ToolPreview> {
    let entry = BY_NAME.get(name)?;
    let place = named_places(name, args).unwrap_or_default();
    let what = format!(
        "{}: {}",
        entry.group.replace('_', " "),
        entry.action.replace('_', " ")
    );
    Some(ToolPreview {
        title: clip(format!("{what} {place}").trim()),
        path: args["path"]
            .as_str()
            .and_then(|raw| resolve(root, raw).ok())
            .map(|path| crate::relative(root, &path))
            .filter(|path| !path.is_empty()),
        note: (entry.effect != Effect::Read).then(|| {
            let shown = serde_json::to_string_pretty(args).unwrap_or_default();
            shown.chars().take(4096).collect()
        }),
        ..ToolPreview::default()
    })
}

pub(crate) fn specs() -> Vec<ToolSpec> {
    all()
        .map(|entry| ToolSpec {
            name: entry.name.to_owned(),
            description: entry.about.to_owned(),
            input_schema: RawValue::from_string(schema(entry.fields).to_string())
                .expect("a json schema round trips through serde_json"),
            origin: ToolOrigin::Builtin,
        })
        .collect()
}

fn schema(fields: &str) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in fields.split(';').map(str::trim).filter(|f| !f.is_empty()) {
        let mut parts = field.splitn(3, ' ');
        let name = parts.next().unwrap_or_default();
        let kind = parts.next().unwrap_or("s");
        let about = parts.next().unwrap_or_default().trim();
        let key = name.trim_end_matches('*');
        if key != name {
            required.push(key);
        }
        let mut value = match kind {
            "i" => json!({"type":"integer","minimum":0}),
            "n" => json!({"type":"number"}),
            "b" => json!({"type":"boolean"}),
            "l" => json!({"type":"array","items":{"type":"string"}}),
            "f" => json!({"type":"array","items":{"type":"number"}}),
            "o" => json!({"type":"object"}),
            choices if choices.contains('|') => {
                json!({"type":"string","enum":choices.split('|').collect::<Vec<_>>()})
            }
            _ => json!({"type":"string"}),
        };
        if !about.is_empty() {
            value["description"] = json!(about);
        }
        properties.insert(key.to_owned(), value);
    }
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(crate) async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    let entry = BY_NAME.get(name).ok_or_else(|| {
        ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("there is no tool named {name}"),
        )
    })?;
    match entry.run {
        Run::Local(handler) => {
            let args = args.clone();
            let session = context.session.to_owned();
            let scope = context.scope.to_owned();
            let root = context.root.to_owned();
            let shell = context.shell;
            let cancel = context.cancel.clone();
            tokio::task::spawn_blocking(move || {
                handler(
                    &ToolContext {
                        session: &session,
                        scope: &scope,
                        root: &root,
                        shell,
                        cancel,
                        output: None,
                    },
                    &args,
                )
            })
            .await
            .unwrap_or_else(|error| {
                Err(ToolError::new(
                    ErrorCode::Internal,
                    format!("tool worker failed: {error}"),
                ))
            })
        }
        Run::Git {
            build,
            accepts,
            show,
        } => {
            let command = build(context, args)?;
            let text = crate::git::capture(context, &command, accepts).await?;
            Ok(show(&text, args))
        }
        Run::Postgres => tokio::select! {
            () = context.cancel.cancelled() => Err(cancelled()),
            result = database::server(entry.action, context, args) => result,
        },
        Run::Live => {
            let own = |tools: &[Entry]| tools.iter().any(|known| known.name == name);
            if own(devices::TOOLS) {
                devices::run(name, context, args).await
            } else if own(recorder::TOOLS) {
                recorder::run(name, context, args).await
            } else {
                programs::run(name, context, args).await
            }
        }
        Run::Web => tokio::select! {
            () = context.cancel.cancelled() => Err(cancelled()),
            result = async {
                if web_checks::TOOLS.iter().any(|known| known.name == name) {
                    web_checks::run(entry.action, context, args).await
                } else if name.starts_with("package_info") {
                    packages::run(entry.action, context, args).await
                } else {
                    net::run(entry.action, args).await
                }
            } => result,
        },
    }
}

fn cancelled() -> ToolError {
    ToolError::new(ErrorCode::Cancelled, "the tool was stopped")
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolFailed, message)
}

fn check(context: &ToolContext<'_>) -> Result<(), ToolError> {
    if context.cancel.is_cancelled() {
        return Err(cancelled());
    }
    Ok(())
}

fn limit(args: &Value, default: usize) -> Result<usize, ToolError> {
    Ok(number_arg(args, "limit")?
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(default)
        .clamp(1, MAX_ROWS))
}

fn count(args: &Value, key: &str, default: usize) -> Result<usize, ToolError> {
    Ok(number_arg(args, key)?
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(default))
}

fn strings(args: &Value, key: &str) -> Vec<String> {
    match &args[key] {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Value::String(text) => vec![text.clone()],
        _ => Vec::new(),
    }
}

fn numbers(args: &Value, key: &str) -> Result<Vec<f64>, ToolError> {
    let values: Vec<f64> = args[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    if values.is_empty() {
        return Err(invalid(format!("{key} must hold at least one number")));
    }
    Ok(values)
}

fn regex(pattern: &str) -> Result<regex::Regex, ToolError> {
    regex::Regex::new(pattern).map_err(|error| invalid(format!("invalid pattern: {error}")))
}

fn fixed(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("a built-in pattern is valid")
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= LINE_CHARS {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(LINE_CHARS).collect();
    short.push('…');
    short
}

fn report(what: &str, rows: &[String], limit: usize) -> String {
    if rows.is_empty() {
        return format!("No {what} found.");
    }
    let mut text = format!("{} {what}", rows.len());
    for row in rows.iter().take(limit) {
        text.push('\n');
        text.push_str(row);
    }
    if rows.len() > limit {
        let _ = write!(
            text,
            "\n… and {} more; raise limit or narrow path and glob",
            rows.len() - limit
        );
    }
    text
}

fn ranked<K: Ord + Clone>(counts: impl IntoIterator<Item = (K, usize)>) -> Vec<(K, usize)> {
    let mut rows: Vec<(K, usize)> = counts.into_iter().collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows
}

fn root(context: &ToolContext<'_>) -> Result<PathBuf, ToolError> {
    resolve(context.root, ".")
}

fn existing(context: &ToolContext<'_>, args: &Value, key: &str) -> Result<PathBuf, ToolError> {
    let raw = string_arg(args, key)?;
    let path = resolve(context.root, &raw)?;
    crate::ignore_file::refuse(context.root, &path)?;
    if !path.is_file() {
        return Err(invalid(format!("{raw} is not a file in this project")));
    }
    Ok(path)
}

fn folder(context: &ToolContext<'_>, args: &Value, key: &str) -> Result<PathBuf, ToolError> {
    let raw = optional_string(args, key)?.unwrap_or_else(|| ".".to_owned());
    let path = resolve(context.root, &raw)?;
    crate::ignore_file::refuse(context.root, &path)?;
    if !path.is_dir() {
        return Err(invalid(format!("{raw} is not a folder in this project")));
    }
    Ok(path)
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, ToolError> {
    let size = path
        .metadata()
        .map_err(|error| failed(error.to_string()))?
        .len();
    if size > MAX_INPUT_BYTES {
        return Err(invalid("the file is larger than 16 MiB"));
    }
    std::fs::read(path).map_err(|error| failed(error.to_string()))
}

fn read_text(path: &Path) -> Result<String, ToolError> {
    let bytes = read_bytes(path)?;
    if let Some(text) = wide_text(&bytes) {
        return Ok(text);
    }
    String::from_utf8(bytes).map_err(|_| invalid("the file is not UTF-8 or UTF-16 text"))
}

fn plain_text(path: &Path) -> Result<String, ToolError> {
    String::from_utf8(read_bytes(path)?)
        .map_err(|_| invalid("the file is not UTF-8 text, so it was not changed"))
}

fn wide_text(bytes: &[u8]) -> Option<String> {
    let unit: fn([u8; 2]) -> u16 = match bytes {
        [0xff, 0xfe, ..] => u16::from_le_bytes,
        [0xfe, 0xff, ..] => u16::from_be_bytes,
        _ => return None,
    };
    let units: Vec<u16> = bytes[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| unit(*pair))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn input(context: &ToolContext<'_>, args: &Value) -> Outcome {
    match (args["text"].as_str(), args["path"].as_str()) {
        (Some(text), None) => Ok(text.to_owned()),
        (None, Some(_)) => read_text(&existing(context, args, "path")?),
        _ => Err(invalid("give either text or path")),
    }
}

fn files(context: &ToolContext<'_>, args: &Value) -> Result<Vec<PathBuf>, ToolError> {
    let raw = optional_string(args, "path")?.unwrap_or_else(|| ".".to_owned());
    let base = resolve(context.root, &raw)?;
    crate::ignore_file::refuse(context.root, &base)?;
    if !base.exists() {
        return Err(invalid(format!("{raw} does not exist in this project")));
    }
    let pattern = optional_string(args, "glob")?
        .map(|pattern| {
            globset::GlobBuilder::new(&pattern)
                .literal_separator(false)
                .build()
                .map(|glob| (glob.compile_matcher(), pattern.contains('/')))
                .map_err(|error| invalid(format!("invalid glob: {error}")))
        })
        .transpose()?;
    let options = Options {
        hidden: Hidden::SearchWithoutSecrets,
        ..Options::default()
    };
    let mut found = Vec::new();
    for entry in walk(&root(context)?, &base, options).0.flatten() {
        check(context)?;
        if !is_file(&entry) {
            continue;
        }
        if let Some((matcher, whole)) = &pattern {
            let matched = if *whole {
                matcher.is_match(name_of(context, entry.path()))
            } else {
                matcher.is_match(entry.file_name())
            };
            if !matched {
                continue;
            }
        }
        found.push(entry.into_path());
        if found.len() == MAX_FILES {
            break;
        }
    }
    Ok(found)
}

fn name_of(context: &ToolContext<'_>, path: &Path) -> String {
    crate::relative(context.root, path)
}

fn extension(path: &Path) -> String {
    path.extension()
        .map_or_default(|part| part.to_string_lossy().to_ascii_lowercase())
}

fn small_text(path: &Path) -> Option<String> {
    if path.metadata().ok()?.len() > MAX_SCANNED_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.iter().take(8000).any(|byte| *byte == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn each_text(
    context: &ToolContext<'_>,
    args: &Value,
    mut visit: impl FnMut(&Path, &str, &str),
) -> Result<usize, ToolError> {
    let mut read = 0;
    for path in files(context, args)? {
        check(context)?;
        if let Some(text) = small_text(&path) {
            read += 1;
            visit(&path, &name_of(context, &path), &text);
        }
    }
    Ok(read)
}

fn is_lock_or_generated(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name);
    matches!(extension(Path::new(file)).as_str(), "lock" | "map")
        || file.ends_with(".min.js")
        || file.ends_with(".min.css")
        || matches!(
            file,
            "package-lock.json" | "pnpm-lock.yaml" | "npm-shrinkwrap.json" | "go.sum"
        )
}

#[allow(clippy::cast_precision_loss)]
fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

#[cfg(test)]
mod tests;
