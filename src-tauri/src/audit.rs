use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Map, Value, json};

const FILE_NAME: &str = "audit.jsonl";
const ROTATED_NAME: &str = "audit.1.jsonl";
const MAX_BYTES: u64 = 5 * 1024 * 1024;
const PREVIEW_CHARS: usize = 200;

#[cfg(not(test))]
static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(not(test))]
static DIRECTORY: std::sync::OnceLock<Mutex<Option<PathBuf>>> = std::sync::OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_CONFIG: std::cell::RefCell<(bool, Option<PathBuf>)> =
        const { std::cell::RefCell::new((false, None)) };
}

pub fn configure(enabled: bool, directory: Option<PathBuf>) {
    #[cfg(test)]
    {
        TEST_CONFIG.with(|cell| *cell.borrow_mut() = (enabled, directory));
    }
    #[cfg(not(test))]
    {
        ENABLED.store(enabled, std::sync::atomic::Ordering::Release);
        *DIRECTORY
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = directory;
    }
}

pub fn enabled() -> bool {
    #[cfg(test)]
    {
        TEST_CONFIG.with(|cell| cell.borrow().0)
    }
    #[cfg(not(test))]
    {
        ENABLED.load(std::sync::atomic::Ordering::Acquire)
    }
}

fn default_directory() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(
        || PathBuf::from("."),
        |base| PathBuf::from(base).join("BarryHarness").join("logs"),
    )
}

fn directory() -> PathBuf {
    #[cfg(test)]
    {
        TEST_CONFIG
            .with(|cell| cell.borrow().1.clone())
            .unwrap_or_else(default_directory)
    }
    #[cfg(not(test))]
    {
        DIRECTORY
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_else(default_directory)
    }
}

pub fn path() -> PathBuf {
    directory().join(FILE_NAME)
}

fn rotated() -> PathBuf {
    directory().join(ROTATED_NAME)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

pub fn record(kind: &str, fields: Value) -> Option<Value> {
    if !enabled() {
        return None;
    }
    let mut entry = Map::new();
    entry.insert("time".to_owned(), json!(now()));
    entry.insert("kind".to_owned(), json!(kind));
    if let Value::Object(fields) = fields {
        for (key, value) in fields {
            entry.insert(key, value);
        }
    }
    let entry = Value::Object(entry);
    if let Err(error) = append(&entry) {
        tracing::warn!(%error, "the audit entry could not be written");
        return None;
    }
    Some(entry)
}

fn append(entry: &Value) -> std::io::Result<()> {
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().unwrap_or_else(PoisonError::into_inner);
    let folder = directory();
    fs::create_dir_all(&folder)?;
    let file = folder.join(FILE_NAME);
    rotate_if_needed(&file, &folder.join(ROTATED_NAME))?;
    let mut line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
    line.push('\n');
    let mut handle = OpenOptions::new().create(true).append(true).open(&file)?;
    handle.write_all(line.as_bytes())
}

fn rotate_if_needed(file: &Path, rotated: &Path) -> std::io::Result<()> {
    let size = fs::metadata(file).map_or(0, |meta| meta.len());
    if size < MAX_BYTES {
        return Ok(());
    }
    if rotated.exists() {
        fs::remove_file(rotated)?;
    }
    fs::rename(file, rotated)
}

pub fn read(limit: usize) -> Vec<Value> {
    let mut entries = Vec::new();
    for file in [rotated(), path()] {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(line) {
                entries.push(value);
            }
        }
    }
    let skip = entries.len().saturating_sub(limit);
    entries.split_off(skip)
}

pub fn preview(arguments: &str) -> String {
    let masked = bh_provider::redact_secrets(arguments);
    let trimmed = masked.trim();
    let mut out: String = trimmed.chars().take(PREVIEW_CHARS).collect();
    if trimmed.chars().count() > PREVIEW_CHARS {
        out.push_str("...");
    }
    out
}

pub fn tool_decision(tool: &str, decision: &str, reason: &str, session: &str, arguments: &str) {
    record(
        "tool_decision",
        json!({
            "tool": tool,
            "decision": decision,
            "reason": reason,
            "session": session,
            "arguments": preview(arguments),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    static SERIAL: Mutex<()> = Mutex::new(());

    fn scratch() -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "bh-audit-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn nothing_is_written_while_the_log_is_off() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = scratch();
        configure(false, Some(folder.clone()));
        assert!(record("tool_decision", json!({"tool": "run_shell"})).is_none());
        assert!(!folder.join(FILE_NAME).exists());
        configure(false, None);
        fs::remove_dir_all(folder).ok();
    }

    #[test]
    fn entries_are_json_lines_with_time_and_kind() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = scratch();
        configure(true, Some(folder.clone()));
        tool_decision(
            "run_shell",
            "deny",
            "the operator denied this tool call",
            "session-1",
            &format!(
                r#"{{"command":"echo {key}"}}"#,
                key = sample("sk-", "abcdefghijklmnopqrstuvwxyz123456")
            ),
        );
        assert!(record("settings_saved", json!({"keys": ["audit_log"]})).is_some());
        let last = read(1);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0]["kind"], "settings_saved");
        configure(false, None);

        let text = fs::read_to_string(folder.join(FILE_NAME)).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("each line is JSON"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["kind"], "tool_decision");
        assert_eq!(lines[0]["tool"], "run_shell");
        assert_eq!(lines[0]["decision"], "deny");
        assert!(lines[0]["time"].as_u64().unwrap() > 1_700_000_000);
        assert!(
            !lines[0]["arguments"]
                .as_str()
                .unwrap()
                .contains("wxyz123456"),
            "{}",
            lines[0]["arguments"]
        );
        assert!(
            lines[0]["arguments"]
                .as_str()
                .unwrap()
                .contains("[REDACTED]")
        );
        assert_eq!(lines[1]["kind"], "settings_saved");
        fs::remove_dir_all(folder).ok();
    }

    #[test]
    fn a_large_log_is_rotated() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = scratch();
        configure(true, Some(folder.clone()));
        let big = "x".repeat(1024);
        fs::write(folder.join(FILE_NAME), format!("{big}\n").repeat(6_000)).unwrap();
        assert!(fs::metadata(folder.join(FILE_NAME)).unwrap().len() >= MAX_BYTES);
        assert!(record("tool_decision", json!({"tool": "read_file"})).is_some());
        let entries = read(usize::MAX);
        configure(false, None);
        assert!(folder.join(ROTATED_NAME).exists());
        let fresh = fs::read_to_string(folder.join(FILE_NAME)).unwrap();
        assert_eq!(fresh.lines().count(), 1);
        assert_eq!(entries.last().unwrap()["kind"], "tool_decision");
        assert_eq!(
            entries.len(),
            1,
            "only the fresh entry is JSON; the old filler lines are skipped"
        );
        fs::remove_dir_all(folder).ok();
    }

    fn sample(prefix: &str, body: &str) -> String {
        format!("{prefix}{body}")
    }

    #[test]
    fn a_preview_is_short_and_masked() {
        let text = preview(&format!(
            r#"{{"key":"{key}"}}"#,
            key = sample("sk-", "abcdefghijklmnopqrstuvwxyz123456")
        ));
        assert!(!text.contains("wxyz123456"), "{text}");
        let long = preview(&"a".repeat(500));
        assert_eq!(long.chars().count(), PREVIEW_CHARS + 3);
        assert!(long.ends_with("..."));
    }

    #[test]
    fn an_empty_or_missing_log_reads_as_no_entries() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = scratch();
        configure(false, Some(folder.clone()));
        assert_eq!(read(10).len(), 0);
        configure(false, None);
        fs::remove_dir_all(folder).ok();
    }
}
