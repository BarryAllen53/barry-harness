use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use bh_types::ErrorCode;
use serde::Serialize;
use serde_json::Value;
use tracing_subscriber::{
    Layer, Registry,
    filter::{LevelFilter, Targets},
    fmt::writer::BoxMakeWriter,
    layer::SubscriberExt,
    reload,
    util::SubscriberInitExt,
};

const LOG_FILE: &str = "barry.log";
const LOG_LIMIT_BYTES: u64 = 5 * 1024 * 1024;
const LOG_FILES_KEPT: usize = 5;
static LIMIT_BYTES: AtomicU64 = AtomicU64::new(LOG_LIMIT_BYTES);
static FILES_KEPT: AtomicUsize = AtomicUsize::new(LOG_FILES_KEPT);
static TOOL_DETAILS: AtomicBool = AtomicBool::new(true);
static FRONTEND: AtomicBool = AtomicBool::new(true);
static RELOAD: OnceLock<reload::Handle<Targets, Registry>> = OnceLock::new();
const MAX_FRONTEND_LINES_PER_MINUTE: u64 = 200;
const RECENT_SCAN_BYTES: u64 = 768 * 1024;
const MAX_FRONTEND_LINE: usize = 4_000;
const MAX_SUMMARY_VALUE: usize = 160;
const OWN_TARGETS: [&str; 16] = [
    "barry",
    "bh_anthropic",
    "bh_antigravity",
    "bh_auth",
    "bh_claude_cli",
    "bh_compat",
    "bh_config",
    "bh_ext",
    "bh_gemini",
    "bh_openai",
    "bh_process",
    "bh_provider",
    "bh_router",
    "bh_store",
    "bh_tools",
    "bh_types",
];

struct Rotating {
    directory: PathBuf,
    file: Option<File>,
    size: u64,
    limit: u64,
    keep: usize,
    fixed: bool,
}

fn numbered(directory: &Path, number: usize) -> PathBuf {
    directory.join(format!("barry.{number}.log"))
}

impl Rotating {
    fn open(directory: PathBuf, limit: u64, keep: usize) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        let mut log = Self {
            directory,
            file: None,
            size: 0,
            limit,
            keep,
            fixed: true,
        };
        let existing = fs::metadata(log.directory.join(LOG_FILE)).map_or(0, |meta| meta.len());
        if existing >= limit {
            log.rotate();
        }
        log.reopen()?;
        Ok(log)
    }

    fn live(directory: PathBuf) -> io::Result<Self> {
        let mut log = Self::open(
            directory,
            LIMIT_BYTES.load(Ordering::Relaxed),
            FILES_KEPT.load(Ordering::Relaxed),
        )?;
        log.fixed = false;
        Ok(log)
    }

    fn limit(&self) -> u64 {
        if self.fixed {
            self.limit
        } else {
            LIMIT_BYTES.load(Ordering::Relaxed)
        }
    }

    fn keep(&self) -> usize {
        if self.fixed {
            self.keep
        } else {
            FILES_KEPT.load(Ordering::Relaxed)
        }
    }

    fn reopen(&mut self) -> io::Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.directory.join(LOG_FILE))?;
        self.size = file.metadata().map_or(0, |meta| meta.len());
        self.file = Some(file);
        Ok(())
    }

    fn rotate(&mut self) {
        self.file = None;
        let keep = self.keep();
        let _ = fs::remove_file(numbered(&self.directory, keep));
        for number in (1..keep).rev() {
            let _ = fs::rename(
                numbered(&self.directory, number),
                numbered(&self.directory, number + 1),
            );
        }
        let _ = fs::rename(self.directory.join(LOG_FILE), numbered(&self.directory, 1));
    }
}

impl Write for Rotating {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.size > 0 && self.size + buf.len() as u64 > self.limit() {
            self.rotate();
            self.reopen()?;
        }
        if self.file.is_none() {
            self.reopen()?;
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("the log file is not open"));
        };
        let written = file.write(buf)?;
        self.size += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

fn level_from_env() -> Option<LevelFilter> {
    env::var("BARRY_LOG").ok()?.trim().parse().ok()
}

fn filter_for(level: &str) -> Targets {
    if let Some(level) = level_from_env() {
        return Targets::new().with_default(level);
    }
    match level {
        "errors" => Targets::new().with_default(LevelFilter::ERROR),
        "warnings" => Targets::new().with_default(LevelFilter::WARN),
        "normal" => Targets::new().with_default(LevelFilter::INFO),
        "everything" => Targets::new().with_default(LevelFilter::TRACE),
        _ => Targets::new()
            .with_default(LevelFilter::INFO)
            .with_targets(OWN_TARGETS.iter().map(|name| (*name, LevelFilter::DEBUG))),
    }
}

pub fn apply(logs: &bh_config::LogSettings) {
    LIMIT_BYTES.store(u64::from(logs.max_file_mb) * 1024 * 1024, Ordering::Relaxed);
    FILES_KEPT.store(
        usize::try_from(logs.files_kept).unwrap_or(LOG_FILES_KEPT),
        Ordering::Relaxed,
    );
    TOOL_DETAILS.store(logs.tool_details, Ordering::Relaxed);
    FRONTEND.store(logs.frontend, Ordering::Relaxed);
    if let Some(handle) = RELOAD.get() {
        let level = logs.level.clone();
        if let Err(error) = handle.modify(|current| *current = filter_for(&level)) {
            tracing::warn!(%error, "the log level could not be changed");
        }
    }
}

pub fn tool_details() -> bool {
    TOOL_DETAILS.load(Ordering::Relaxed)
}

pub fn init() {
    let opened = log_directory().and_then(Rotating::live);
    let (writer, failure) = match opened {
        Ok(file) => (BoxMakeWriter::new(Mutex::new(file)), None),
        Err(error) => (BoxMakeWriter::new(io::stderr), Some(error)),
    };
    let (levels, handle) = reload::Layer::new(filter_for("detailed"));
    let _ = RELOAD.set(handle);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false)
                .with_file(true)
                .with_line_number(true)
                .with_filter(levels),
        )
        .init();
    install_panic_hook();
    if let Some(error) = failure {
        tracing::warn!(%error, "the log file could not be opened, logging to stderr");
    }
}

pub fn log_directory() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("BarryHarness").join("logs"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is not set"))
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map_or_else(
            || "unknown".to_owned(),
            |spot| format!("{}:{}", spot.file(), spot.line()),
        );
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_owned());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        tracing::error!(
            target: "panic",
            %location,
            %thread,
            "A part of Barry crashed (a panic): {message}\n{}",
            std::backtrace::Backtrace::force_capture()
        );
        previous(info);
    }));
}

pub fn banner(settings: &bh_config::Settings) {
    let executable =
        env::current_exe().map_or_else(|_| "unknown".to_owned(), |path| path.display().to_string());
    let directory =
        log_directory().map_or_else(|_| "unknown".to_owned(), |path| path.display().to_string());
    let verbosity = level_from_env().map_or_else(
        || {
            "info, with debug for Barry's own code (set BARRY_LOG=debug or trace for more)"
                .to_owned()
        },
        |level| format!("{level} for everything (from BARRY_LOG)"),
    );
    tracing::info!(
        "Barry {} starting | pid {} | {} {} | {executable}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        env::consts::OS,
        env::consts::ARCH,
    );
    tracing::info!(
        "logs are written to {directory} (up to {LOG_FILES_KEPT} older files of 5 MB are kept) | verbosity: {verbosity}"
    );
    tracing::info!(
        "settings | provider={} model={} effort={} permission={} shell={} plan_mode={} auto_memory={} projects={} active_project={} mcp_servers={} fallback_models={} tool_rules={} tool_hook={}",
        settings.provider,
        settings.model,
        settings.effort,
        settings.permission_mode,
        settings.shell,
        settings.plan_mode,
        settings.auto_memory,
        settings.projects.len(),
        settings.active_project.as_deref().unwrap_or("none"),
        settings.mcp_servers.len(),
        settings.fallback_models.len(),
        settings.tool_rules.len(),
        !settings.tool_hook.trim().is_empty(),
    );
}

fn close_label(close: &bh_types::ipc::CloseReason) -> String {
    match close {
        bh_types::ipc::CloseReason::Completed { stop_reason } => {
            format!("completed ({stop_reason:?})")
        }
        bh_types::ipc::CloseReason::Cancelled => "stopped by the user".to_owned(),
        bh_types::ipc::CloseReason::Failed { error } => {
            format!("failed ({})", error.code.as_str())
        }
    }
}

pub fn turn_finished(
    close: &bh_types::ipc::CloseReason,
    context: &crate::run_context::RunContext,
    correlation_id: &str,
) {
    let (model_calls, tool_calls) = context.counts();
    let (input, output) = context
        .usages()
        .iter()
        .filter_map(|entry| entry.usage.as_ref())
        .fold((0_u64, 0_u64), |(input, output), usage| {
            (
                input.saturating_add(usage.total_input()),
                output.saturating_add(usage.output_tokens),
            )
        });
    tracing::info!(
        correlation_id,
        model_calls,
        tool_calls,
        input_tokens = input,
        output_tokens = output,
        duration_ms = u64::try_from(context.clock.elapsed().as_millis()).unwrap_or(u64::MAX),
        "turn finished: {}",
        close_label(close)
    );
    if let bh_types::ipc::CloseReason::Failed { error } = close {
        failure(
            "the turn ended with an error",
            error.code,
            &error.message,
            correlation_id,
        );
    }
}

pub fn failure(context: &str, code: ErrorCode, detail: &str, correlation_id: &str) {
    tracing::warn!(
        code = code.as_str(),
        correlation_id,
        detail = %redact(detail),
        "{context}: {}. How to fix: {}.",
        code.explanation(),
        code.fix()
    );
}

const KEYWORDS: [&str; 15] = [
    "bearer",
    "basic",
    "authorization",
    "api_key",
    "apikey",
    "api-key",
    "access_token",
    "refresh_token",
    "token",
    "secret",
    "password",
    "passwd",
    "username",
    "_user",
    "_pass",
];
const PREFIXES: [&str; 6] = ["sk-", "sk_", "ghp_", "gho_", "xoxb-", "AIza"];

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'~' | b'+' | b'/' | b'=')
}

fn run_end(bytes: &[u8], from: usize) -> usize {
    let mut end = from;
    while end < bytes.len() && is_token_byte(bytes[end]) {
        end += 1;
    }
    end
}

pub fn redact(text: &str) -> String {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let lower = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        let mut hidden: Option<(usize, usize)> = None;
        if PREFIXES
            .iter()
            .any(|prefix| bytes[index..].starts_with(prefix.as_bytes()))
        {
            let end = run_end(bytes, index);
            if end - index >= 16 {
                hidden = Some((index, end));
            }
        } else if let Some(keyword) = KEYWORDS
            .iter()
            .find(|keyword| lower[index..].starts_with(keyword.as_bytes()))
        {
            let mut start = index + keyword.len();
            let separators = start;
            while start < bytes.len()
                && start - separators < 4
                && matches!(bytes[start], b' ' | b'=' | b':' | b'"' | b'\'')
            {
                start += 1;
            }
            let assigned = bytes[separators..start]
                .iter()
                .any(|b| matches!(b, b'=' | b':'));
            let scheme = matches!(*keyword, "basic" | "bearer");
            if *keyword == "authorization"
                && (lower[start..].starts_with(b"bearer ") || lower[start..].starts_with(b"basic "))
            {
                index = start;
                continue;
            }
            let mut end = run_end(bytes, start);
            if assigned || scheme {
                while end < bytes.len()
                    && !bytes[end].is_ascii_whitespace()
                    && !matches!(bytes[end], b'&' | b'"' | b'\'' | b',' | b';' | b'}')
                {
                    end += 1;
                }
            }
            if start > separators && end > start && (end - start >= 12 || assigned || scheme) {
                hidden = Some((start, end));
            }
        }
        match hidden {
            Some((start, end)) => {
                out.push_str(&text[copied..start]);
                out.push_str("[hidden]");
                copied = end;
                index = end;
            }
            None => index += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn clip(text: &str, limit: usize) -> String {
    let single: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= limit {
        return single;
    }
    let kept: String = single.chars().take(limit).collect();
    format!("{kept}...")
}

pub fn tool_summary(arguments: &str) -> String {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(arguments) else {
        return "unparsed arguments".to_owned();
    };
    let mut parts: Vec<String> = Vec::new();
    for key in ["path", "name", "action"] {
        if let Some(text) = map.get(key).and_then(Value::as_str) {
            parts.push(format!("{key}={}", clip(&redact(text), MAX_SUMMARY_VALUE)));
        }
    }
    for key in [
        "content",
        "new_string",
        "patch",
        "text",
        "script",
        "code",
        "command",
        "pattern",
        "query",
        "url",
        "uri",
    ] {
        if let Some(text) = map.get(key).and_then(Value::as_str) {
            parts.push(format!("{key}=({} characters)", text.chars().count()));
        }
    }
    if parts.is_empty() {
        parts.push(format!("{} arguments", map.len()));
    }
    parts.join(" ")
}

pub fn first_lines(text: &str, lines: usize, limit: usize) -> String {
    let joined = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(lines)
        .collect::<Vec<_>>()
        .join(" | ");
    clip(&redact(&joined), limit)
}

fn minute() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / 60)
}

fn allowed() -> bool {
    static WINDOW: AtomicU64 = AtomicU64::new(0);
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = minute();
    if WINDOW.swap(now, Ordering::AcqRel) != now {
        COUNT.store(0, Ordering::Release);
    }
    COUNT.fetch_add(1, Ordering::AcqRel) < MAX_FRONTEND_LINES_PER_MINUTE
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub time: String,
    pub level: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogInfo {
    pub directory: String,
    pub files: usize,
    pub bytes: u64,
}

fn parse_entry(line: &str) -> Option<LogEntry> {
    let (time, rest) = line.split_once(char::is_whitespace)?;
    if !time.starts_with("20") || !time.contains('T') {
        return None;
    }
    let rest = rest.trim_start();
    let (level, text) = rest.split_once(char::is_whitespace)?;
    Some(LogEntry {
        time: time.trim_end_matches('Z').replace('T', " "),
        level: level.to_owned(),
        text: text.trim().to_owned(),
    })
}

fn read_tail(path: &Path) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let length = file.metadata().map_or(0, |meta| meta.len());
    if length > RECENT_SCAN_BYTES {
        let _ = std::io::Seek::seek(
            &mut file,
            std::io::SeekFrom::Start(length - RECENT_SCAN_BYTES),
        );
    }
    let mut bytes = Vec::new();
    let _ = std::io::Read::read_to_end(&mut file, &mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn problems_in(text: &str, limit: usize) -> Vec<LogEntry> {
    let mut entries: Vec<LogEntry> = Vec::new();
    for line in text.lines() {
        match parse_entry(line) {
            Some(entry) => entries.push(entry),
            None => {
                if let Some(last) = entries.last_mut()
                    && last.text.len() < MAX_FRONTEND_LINE
                    && !line.trim().is_empty()
                {
                    last.text.push_str(" | ");
                    last.text.push_str(line.trim());
                }
            }
        }
    }
    entries
        .into_iter()
        .filter(|entry| matches!(entry.level.as_str(), "WARN" | "ERROR"))
        .rev()
        .take(limit)
        .collect()
}

#[tauri::command]
pub fn logs_recent(limit: usize) -> Vec<LogEntry> {
    let limit = limit.clamp(1, 200);
    let Ok(directory) = log_directory() else {
        return Vec::new();
    };
    let mut found = problems_in(&read_tail(&directory.join(LOG_FILE)), limit);
    if found.len() < limit {
        let older = problems_in(&read_tail(&numbered(&directory, 1)), limit - found.len());
        found.extend(older);
    }
    for entry in &mut found {
        entry.text = redact(&entry.text);
    }
    found
}

fn is_log_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("log"))
}

#[tauri::command]
pub fn logs_info() -> LogInfo {
    let Ok(directory) = log_directory() else {
        return LogInfo {
            directory: String::new(),
            files: 0,
            bytes: 0,
        };
    };
    let (mut files, mut bytes) = (0, 0);
    for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("barry") && is_log_file(&name) {
            files += 1;
            bytes += entry.metadata().map_or(0, |meta| meta.len());
        }
    }
    LogInfo {
        directory: directory.display().to_string(),
        files,
        bytes,
    }
}

#[tauri::command]
pub fn logs_clear() -> usize {
    let Ok(directory) = log_directory() else {
        return 0;
    };
    let mut removed = 0;
    for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = name.starts_with("barry.") && name != LOG_FILE && is_log_file(&name);
        if old && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn log_frontend(level: String, message: String) {
    if !FRONTEND.load(Ordering::Relaxed) || !allowed() {
        return;
    }
    let message = redact(&message.chars().take(MAX_FRONTEND_LINE).collect::<String>());
    match level.as_str() {
        "error" => tracing::error!(target: "frontend", "{message}"),
        "warn" => tracing::warn!(target: "frontend", "{message}"),
        _ => tracing::info!(target: "frontend", "{message}"),
    }
}

#[tauri::command]
pub fn log_open_folder() -> Result<(), String> {
    let directory = log_directory().map_err(|error| error.to_string())?;
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    open::that(&directory).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::{Rotating, clip, first_lines, numbered, redact, tool_summary};

    fn scratch(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("bh-log-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        path
    }

    #[test]
    fn secrets_are_hidden_but_ordinary_text_is_kept() {
        let text = "HTTP 401 Authorization: Bearer abcdef1234567890abcdef";
        let hidden = redact(text);
        assert!(!hidden.contains("abcdef1234567890"), "{hidden}");
        assert!(hidden.contains("HTTP 401"), "{hidden}");
        let fake = format!("{}live-1234567890abcdefghij", "sk-");
        let key = redact(&format!(r#"{{"api_key":"{fake}"}}"#));
        assert!(!key.contains("1234567890abcdef"), "{key}");
        assert_eq!(redact("sk-short"), "sk-short");
        assert_eq!(
            redact("the key is missing, max_tokens: 4096"),
            "the key is missing, max_tokens: 4096"
        );
        assert_eq!(
            redact("Türkçe karakterler ğüşiöç kalır"),
            "Türkçe karakterler ğüşiöç kalır"
        );
        assert!(!redact("password=hunter2hunter2hunter2").contains("hunter2"));
        assert_eq!(
            redact("Authorization: Basic abcd"),
            "Authorization: Basic [hidden]"
        );
        assert_eq!(redact("password=ab!ç%40&x=1"), "password=[hidden]&x=1");
        let token = format!("{}_abcdefghijklmnopqrstuvwxyz0123456789", "ghp");
        assert!(!redact(&token).contains("abcdefghij"));
    }

    #[test]
    fn a_tool_summary_names_the_target_and_never_the_file_content() {
        let summary = tool_summary(r#"{"path":"src/a.rs","content":"secret body text"}"#);
        assert_eq!(summary, "path=src/a.rs content=(16 characters)");
        let command = tool_summary(r#"{"command":"git push origin main"}"#);
        assert_eq!(command, "command=(20 characters)");
        let hidden =
            tool_summary(r#"{"pattern":"alice|p4ss","url":"https://host/live/alice/p4ss"}"#);
        assert!(!hidden.contains("alice") && !hidden.contains("p4ss"));
        let hidden = redact("?username=alice&password=p4ss $env:LIVE_PASS='p4ss'");
        assert!(!hidden.contains("alice") && !hidden.contains("p4ss"));
        assert_eq!(tool_summary("not json"), "unparsed arguments");
        assert_eq!(tool_summary(r#"{"x":1,"y":2}"#), "2 arguments");
    }

    #[test]
    fn recent_problems_list_warnings_and_errors_newest_first_with_their_extra_lines() {
        let text = "2026-12-06T17:42:58.041276Z  INFO barry: all fine\n\
2026-12-06T17:42:59.000000Z  WARN barry::agent: src\\agent.rs:1: a tool failed: boom\n\
2026-12-06T17:43:00.000000Z ERROR panic: src\\x.rs:2: it crashed\n\
   0: first backtrace line\n\
\n\
2026-12-06T17:43:01.000000Z DEBUG barry: noise\n";
        let found = super::problems_in(text, 10);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].level, "ERROR");
        assert_eq!(found[0].time, "2026-12-06 17:43:00.000000");
        assert!(
            found[0]
                .text
                .contains("it crashed | 0: first backtrace line"),
            "{}",
            found[0].text
        );
        assert_eq!(found[1].level, "WARN");
        assert_eq!(super::problems_in(text, 1).len(), 1);
        assert_eq!(super::problems_in("not a log line", 5).len(), 0);
    }

    #[test]
    fn each_level_name_builds_a_filter_and_an_unknown_one_means_detailed() {
        for level in bh_config::LOG_LEVELS {
            let _ = super::filter_for(level);
        }
        let unknown = format!("{:?}", super::filter_for("loud"));
        assert_eq!(unknown, format!("{:?}", super::filter_for("detailed")));
        assert_ne!(
            format!("{:?}", super::filter_for("errors")),
            format!("{:?}", super::filter_for("everything"))
        );
    }

    #[test]
    fn long_text_is_clipped_to_one_line() {
        assert_eq!(clip("a\n  b\tc", 10), "a b c");
        assert_eq!(clip(&"x".repeat(20), 5), "xxxxx...");
        assert_eq!(first_lines("one\n\n two \nthree", 2, 50), "one | two");
    }

    #[test]
    fn the_log_rolls_over_and_keeps_a_fixed_number_of_old_files() {
        let directory = scratch("rotate");
        let mut log = Rotating::open(directory.clone(), 100, 2).unwrap();
        for round in 0..6 {
            log.write_all(format!("line {round} {}\n", "x".repeat(40)).as_bytes())
                .unwrap();
        }
        log.flush().unwrap();
        assert!(directory.join("barry.log").is_file());
        assert!(numbered(&directory, 1).is_file());
        assert!(numbered(&directory, 2).is_file());
        assert!(!numbered(&directory, 3).exists());
        let newest = std::fs::read_to_string(directory.join("barry.log")).unwrap();
        assert!(newest.contains("line 5"), "{newest}");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_oversized_existing_log_is_rolled_over_when_opened() {
        let directory = scratch("open");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("barry.log"), "x".repeat(500)).unwrap();
        let _log = Rotating::open(directory.clone(), 100, 3).unwrap();
        assert_eq!(
            std::fs::metadata(directory.join("barry.log"))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            std::fs::metadata(numbered(&directory, 1)).unwrap().len(),
            500
        );
        std::fs::remove_dir_all(directory).ok();
    }
}
