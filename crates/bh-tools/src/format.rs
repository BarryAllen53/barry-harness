use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::Value;

use crate::ToolContext;

static ENABLED: AtomicBool = AtomicBool::new(false);
static CONFIG_DIR: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

const MAX_NOTE: usize = 600;

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Release);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn configure(enabled: bool, config_dir: Option<&Path>) {
    set_enabled(enabled);
    let slot = CONFIG_DIR.get_or_init(|| RwLock::new(None));
    *slot.write().unwrap_or_else(PoisonError::into_inner) = config_dir.map(Path::to_path_buf);
}

fn config_dir() -> Option<PathBuf> {
    CONFIG_DIR
        .get_or_init(|| RwLock::new(None))
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

type Commands = Vec<Vec<String>>;

pub(crate) fn discover(root: &Path) -> HashMap<String, Commands> {
    let mut map = builtins();
    let files = [
        config_dir().map(|dir| dir.join("formatter.json")),
        Some(root.join("formatter.json")),
    ];
    for file in files.into_iter().flatten() {
        if let Ok(text) = std::fs::read_to_string(&file) {
            apply(&mut map, &text);
        }
    }
    map
}

fn builtins() -> HashMap<String, Commands> {
    let mut map = HashMap::new();
    let mut add = |extensions: &[&str], commands: &[&[&str]]| {
        for extension in extensions {
            map.insert(
                (*extension).to_owned(),
                commands
                    .iter()
                    .map(|command| command.iter().map(|part| (*part).to_owned()).collect())
                    .collect(),
            );
        }
    };
    add(&["rs"], &[&["rustfmt", "--edition", "2021"]]);
    add(&["go"], &[&["gofmt", "-w"]]);
    add(&["py", "pyi"], &[&["ruff", "format"], &["black", "-q"]]);
    add(
        &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "java"],
        &[&["clang-format", "-i"]],
    );
    add(&["sh", "bash"], &[&["shfmt", "-w"]]);
    add(
        &[
            "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "json", "jsonc", "css", "scss",
            "less", "html", "htm", "md", "markdown", "yaml", "yml", "vue", "svelte",
        ],
        &[&["prettier", "--write"]],
    );
    add(&["zig"], &[&["zig", "fmt"]]);
    add(&["lua"], &[&["stylua"]]);
    add(&["swift"], &[&["swiftformat"]]);
    add(&["nix"], &[&["nixfmt"]]);
    add(&["ex", "exs"], &[&["mix", "format"]]);
    add(&["kt", "kts"], &[&["ktlint", "-F"]]);
    map
}

fn apply(map: &mut HashMap<String, Commands>, text: &str) {
    let Ok(Value::Object(entries)) = serde_json::from_str::<Value>(text) else {
        return;
    };
    for (key, value) in entries {
        let Some(commands) = parse_commands(&value) else {
            continue;
        };
        map.insert(normalize_key(&key), commands);
    }
}

fn normalize_key(key: &str) -> String {
    key.trim()
        .trim_start_matches("*.")
        .trim_start_matches('.')
        .to_ascii_lowercase()
}

fn parse_commands(value: &Value) -> Option<Commands> {
    match value {
        Value::Null => Some(Vec::new()),
        Value::String(text) => {
            let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
            if words.is_empty() {
                Some(Vec::new())
            } else {
                Some(vec![words])
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Some(Vec::new());
            }
            if items.iter().all(Value::is_string) {
                let words: Vec<String> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                return Some(vec![words]);
            }
            let mut commands: Vec<Vec<String>> = Vec::new();
            for item in items {
                let words = item.as_array()?;
                let mut command = Vec::new();
                for word in words {
                    command.push(word.as_str()?.to_owned());
                }
                commands.push(command);
            }
            Some(commands)
        }
        _ => None,
    }
}

pub(crate) fn touched_files(context: &ToolContext<'_>, name: &str, args: &Value) -> Vec<PathBuf> {
    if args
        .get("dry_run")
        .and_then(crate::lenient_bool)
        .unwrap_or(false)
    {
        return Vec::new();
    }
    let mut files = Vec::new();
    match name {
        "write_file" | "edit_file" | "multi_edit" => {
            if let Some(raw) = args.get("path").and_then(Value::as_str)
                && let Ok(path) = crate::guard::resolve(context.root, raw)
            {
                files.push(path);
            }
        }
        "apply_patch" => {
            let Some(patch) = args.get("patch").and_then(Value::as_str) else {
                return files;
            };
            for line in patch.lines() {
                for prefix in ["*** Add File:", "*** Update File:", "*** Move to:"] {
                    if let Some(rest) = line.strip_prefix(prefix)
                        && let Ok(path) = crate::guard::resolve(context.root, rest.trim())
                        && !files.contains(&path)
                    {
                        files.push(path);
                    }
                }
            }
        }
        _ => {}
    }
    files
}

pub(crate) fn after_edit(
    context: &ToolContext<'_>,
    name: &str,
    args: &Value,
    output: String,
) -> String {
    let files = touched_files(context, name, args);
    if files.is_empty() {
        return output;
    }
    let formatters = discover(context.root);
    let mut notes = String::new();
    for file in files {
        if let Some(note) = format_file(context, &file, &formatters) {
            notes.push('\n');
            notes.push_str(&note);
        }
    }
    output + &notes
}

fn format_file(
    context: &ToolContext<'_>,
    file: &Path,
    formatters: &HashMap<String, Commands>,
) -> Option<String> {
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    let commands = formatters.get(&extension)?;
    let display = crate::relative(context.root, file);
    if commands.is_empty() || !file.is_file() {
        return None;
    }
    let before = std::fs::read(file).ok()?;
    for command in commands {
        let Some((program, rest)) = command.split_first() else {
            continue;
        };
        if program.trim().is_empty() {
            continue;
        }
        let Some(found) = find_program(context.root, program) else {
            continue;
        };
        match run_program(&found, rest, file, context.root) {
            Ok(Ok(())) => {
                let after = std::fs::read(file).ok()?;
                if after != before {
                    if let Ok(text) = String::from_utf8(after) {
                        crate::note_write(context.scope, file, &text);
                    }
                    crate::cache::invalidate(file);
                    return Some(format!("formatted {display} with {program}"));
                }
                return Some(format!("{program} left {display} unchanged"));
            }
            Ok(Err(why)) => {
                return Some(format!(
                    "auto-format did not finish for {display}: {program} failed: {}",
                    shorten(&why)
                ));
            }
            Err(error) => {
                return Some(format!(
                    "auto-format did not finish for {display}: {program} could not start: {error}"
                ));
            }
        }
    }
    None
}

fn run_program(
    program: &Path,
    args: &[String],
    file: &Path,
    root: &Path,
) -> std::io::Result<Result<(), String>> {
    let mut command = if cfg!(windows) && is_batch(program) {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(program);
        command
    } else {
        Command::new(program)
    };
    command
        .args(args)
        .arg(file)
        .current_dir(root)
        .stdin(Stdio::null());
    let output = command.output()?;
    if output.status.success() {
        return Ok(Ok(()));
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    let text = text.trim();
    Ok(Err(if text.is_empty() {
        format!("exit code {:?}", output.status.code())
    } else {
        text.to_owned()
    }))
}

fn is_batch(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("cmd" | "bat")
    )
}

fn find_program(root: &Path, program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() || path.components().count() > 1 {
        return candidates(program)
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| candidate.is_file());
    }
    let local = root.join("node_modules").join(".bin");
    for name in candidates(program) {
        let candidate = local.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let env = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&env) {
        for name in candidates(program) {
            let candidate = directory.join(&name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn candidates(program: &str) -> Vec<String> {
    let mut names = vec![program.to_owned()];
    if cfg!(windows) && Path::new(program).extension().is_none() {
        for extension in ["exe", "cmd", "bat"] {
            names.push(format!("{program}.{extension}"));
        }
    }
    names
}

fn shorten(text: &str) -> String {
    let trimmed = text.trim();
    let mut out: String = trimmed.chars().take(MAX_NOTE).collect();
    if trimmed.chars().count() > MAX_NOTE {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    fn scratch() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "bh-format-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn context(root: &Path) -> ToolContext<'_> {
        ToolContext {
            session: "format-session",
            scope: "format-scope",
            root,
            shell: crate::Shell::Auto,
            cancel: tokio_util::sync::CancellationToken::new(),
            output: None,
        }
    }

    fn fake_formatter(root: &Path, name: &str, marker: &str) -> PathBuf {
        let path = root.join(name);
        #[cfg(windows)]
        std::fs::write(&path, format!("@echo off\r\necho {marker}>>\"%~1\"\r\n")).unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(&path, format!("#!/bin/sh\necho {marker} >> \"$1\"\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn failing_formatter(root: &Path) -> PathBuf {
        let path = root.join(if cfg!(windows) { "fail.cmd" } else { "fail" });
        #[cfg(windows)]
        std::fs::write(
            &path,
            "@echo off\r\necho broken style 1>&2\r\nexit /b 3\r\n",
        )
        .unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(&path, "#!/bin/sh\necho broken style >&2\nexit 3\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn json_path(path: &Path) -> String {
        serde_json::to_string(&path.to_string_lossy()).unwrap()
    }

    #[test]
    fn a_string_command_is_split_and_null_disables_an_extension() {
        assert_eq!(
            parse_commands(&serde_json::json!("prettier --write")),
            Some(vec![vec!["prettier".to_owned(), "--write".to_owned()]])
        );
        assert_eq!(parse_commands(&Value::Null), Some(Vec::new()));
        assert_eq!(parse_commands(&serde_json::json!([])), Some(Vec::new()));
        assert_eq!(
            parse_commands(&serde_json::json!([["ruff", "format"], ["black", "-q"]])),
            Some(vec![
                vec!["ruff".to_owned(), "format".to_owned()],
                vec!["black".to_owned(), "-q".to_owned()],
            ])
        );
        assert_eq!(
            parse_commands(&serde_json::json!(["rustfmt", "--edition", "2021"])),
            Some(vec![vec![
                "rustfmt".to_owned(),
                "--edition".to_owned(),
                "2021".to_owned()
            ]])
        );
        assert_eq!(parse_commands(&serde_json::json!(5)), None);
        assert_eq!(parse_commands(&serde_json::json!([["ok"], 3])), None);
    }

    #[test]
    fn keys_are_normalized() {
        assert_eq!(normalize_key(" *.RS "), "rs");
        assert_eq!(normalize_key(".py"), "py");
        assert_eq!(normalize_key("TS"), "ts");
    }

    #[test]
    fn builtins_cover_the_common_languages() {
        let map = builtins();
        for extension in ["rs", "go", "py", "ts", "c", "sh", "lua", "zig"] {
            assert!(map.contains_key(extension), "{extension}");
        }
        assert_eq!(map["rs"][0][0], "rustfmt");
        assert_eq!(map["py"].len(), 2);
        assert_eq!(map["py"][0][0], "ruff");
        assert_eq!(map["py"][1][0], "black");
        assert_eq!(map["ts"][0][0], "prettier");
    }

    #[test]
    fn a_project_file_overrides_the_defaults() {
        let root = scratch();
        std::fs::write(
            root.join("formatter.json"),
            r#"{"rs":["myfmt","--check"],"*.txt":null,"md":"my-mark"}"#,
        )
        .unwrap();
        let map = discover(&root);
        assert_eq!(
            map["rs"],
            vec![vec!["myfmt".to_owned(), "--check".to_owned()]]
        );
        assert_eq!(map["txt"], Vec::<Vec<String>>::new());
        assert_eq!(map["md"], vec![vec!["my-mark".to_owned()]]);
        assert!(map.contains_key("go"), "defaults stay for other extensions");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_broken_formatter_file_is_ignored() {
        let root = scratch();
        std::fs::write(root.join("formatter.json"), "{not json").unwrap();
        let map = discover(&root);
        assert!(map.contains_key("rs"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_touched_file_set_covers_edits_and_patches() {
        // `touched_files` hands back the resolved path, which on Windows expands the
        // 8.3 short name in the temp directory and separates every component. Compare
        // against the same resolved root, so the assertion is about the file set and
        // not about how the temp directory happens to be spelled.
        let root = scratch().canonicalize().unwrap();
        let context = context(&root);
        let files = touched_files(
            &context,
            "write_file",
            &serde_json::json!({"path": "a/b.rs"}),
        );
        assert_eq!(files, vec![root.join("a").join("b.rs")]);
        let files = touched_files(
            &context,
            "edit_file",
            &serde_json::json!({"path": "a.rs", "dry_run": true}),
        );
        assert_eq!(files.len(), 0);
        let patch = "*** Begin Patch\n*** Add File: x.py\n+print(1)\n*** Update File: y.go\n*** Move to: z.go\n@@\n-a\n+b\n*** Delete File: old.txt\n*** End Patch";
        let files = touched_files(
            &context,
            "apply_patch",
            &serde_json::json!({ "patch": patch }),
        );
        assert_eq!(
            files,
            vec![
                root.join("x.py"),
                root.join("y.go"),
                root.join("z.go")
            ]
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_write_runs_the_configured_formatter_once() {
        let root = scratch();
        let fake = fake_formatter(
            &root,
            if cfg!(windows) { "fake.cmd" } else { "fake" },
            "formatted",
        );
        std::fs::write(
            root.join("formatter.json"),
            format!(r#"{{"fmt":[{}]}}"#, json_path(&fake)),
        )
        .unwrap();
        let context = context(&root);
        let outcome = crate::execute(
            "write_file",
            r#"{"path":"notes.fmt","content":"hello\n"}"#,
            &context,
        )
        .await;
        assert!(!outcome.is_error, "{}", outcome.content);
        let formatted = crate::format::after_edit(
            &context,
            "write_file",
            &serde_json::json!({"path": "notes.fmt"}),
            outcome.content,
        );
        assert!(
            formatted.contains("formatted notes.fmt with"),
            "{formatted}"
        );
        let text = std::fs::read_to_string(root.join("notes.fmt")).unwrap();
        assert!(text.starts_with("hello\nformatted"), "{text:?}");
        assert_eq!(text.lines().count(), 2, "{text:?}");
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_file_without_a_formatter_is_left_alone() {
        let root = scratch();
        let context = context(&root);
        let outcome = crate::execute(
            "write_file",
            r#"{"path":"notes.txt","content":"hello"}"#,
            &context,
        )
        .await;
        assert!(!outcome.is_error);
        let after = crate::format::after_edit(
            &context,
            "write_file",
            &serde_json::json!({"path": "notes.txt"}),
            outcome.content,
        );
        assert_eq!(after, "wrote 5 bytes to notes.txt");
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_disabled_extension_is_skipped() {
        let root = scratch();
        let fake = fake_formatter(
            &root,
            if cfg!(windows) { "fake.cmd" } else { "fake" },
            "formatted",
        );
        std::fs::write(
            root.join("formatter.json"),
            format!(r#"{{"fmt":null,"fmt2":[{}]}}"#, json_path(&fake)),
        )
        .unwrap();
        std::fs::write(root.join("other.fmt2"), "x").unwrap();
        let context = context(&root);
        let outcome = crate::execute(
            "write_file",
            r#"{"path":"notes.fmt","content":"hello"}"#,
            &context,
        )
        .await;
        assert!(!outcome.is_error);
        let after = crate::format::after_edit(
            &context,
            "write_file",
            &serde_json::json!({"path": "notes.fmt"}),
            outcome.content.clone(),
        );
        assert_eq!(
            after, outcome.content,
            "a disabled extension is not formatted"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("notes.fmt")).unwrap(),
            "hello"
        );
        let after = crate::format::after_edit(
            &context,
            "edit_file",
            &serde_json::json!({"path": "other.fmt2", "dry_run": true}),
            "Validated".to_owned(),
        );
        assert_eq!(after, "Validated");
        assert_eq!(
            std::fs::read_to_string(root.join("other.fmt2")).unwrap(),
            "x"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_missing_formatter_is_silent_and_a_failing_one_is_reported() {
        let root = scratch();
        std::fs::write(
            root.join("formatter.json"),
            r#"{"a":["definitely-no-such-formatter-xyz"],"b":["definitely-no-such-formatter-xyz","c"]}"#,
        )
        .unwrap();
        let context = context(&root);
        let outcome =
            crate::execute("write_file", r#"{"path":"x.a","content":"hi"}"#, &context).await;
        let after = crate::format::after_edit(
            &context,
            "write_file",
            &serde_json::json!({"path": "x.a"}),
            outcome.content.clone(),
        );
        assert_eq!(
            after, outcome.content,
            "a missing formatter is skipped quietly"
        );

        let failing = failing_formatter(&root);
        std::fs::write(
            root.join("formatter.json"),
            format!(
                r#"{{"fmt":[{},{}]}}"#,
                json_path(&failing),
                json_path(&failing)
            ),
        )
        .unwrap();
        let outcome =
            crate::execute("write_file", r#"{"path":"y.fmt","content":"hi"}"#, &context).await;
        let after = crate::format::after_edit(
            &context,
            "write_file",
            &serde_json::json!({"path": "y.fmt"}),
            outcome.content,
        );
        assert!(
            after.contains("auto-format did not finish for y.fmt"),
            "{after}"
        );
        assert!(after.contains("broken style"), "{after}");
        assert_eq!(std::fs::read_to_string(root.join("y.fmt")).unwrap(), "hi");
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_formatted_file_is_not_reported_as_changed_on_the_next_edit() {
        let root = scratch();
        let fake = fake_formatter(
            &root,
            if cfg!(windows) { "fake.cmd" } else { "fake" },
            "formatted",
        );
        std::fs::write(
            root.join("formatter.json"),
            format!(r#"{{"fmt":[{}]}}"#, json_path(&fake)),
        )
        .unwrap();
        let context = context(&root);
        let written = crate::execute(
            "write_file",
            r#"{"path":"z.fmt","content":"one\ntwo"}"#,
            &context,
        )
        .await;
        assert!(!written.is_error, "{}", written.content);
        let _ = crate::format::after_edit(
            &context,
            "write_file",
            &serde_json::json!({"path": "z.fmt"}),
            written.content,
        );
        let edited = crate::execute(
            "edit_file",
            r#"{"path":"z.fmt","old_string":"two","new_string":"three"}"#,
            &context,
        )
        .await;
        assert!(!edited.is_error, "{}", edited.content);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_switch_is_independent_of_the_config_folder() {
        let before = enabled();
        set_enabled(!before);
        assert_eq!(enabled(), !before);
        set_enabled(before);
        assert_eq!(enabled(), before);
    }
}
