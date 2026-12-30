use std::fmt::Write as _;

use bh_config::{CompactionSettings, CompressionProfile};
use rtk::bh_bridge::{self, Category};

pub const MIN_TEXT_BYTES: usize = 1024;
pub const GENERIC_FILTER: &str = "generic";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Native,
    Generic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compressed {
    pub text: String,
    pub source: Source,
    pub filter: &'static str,
    pub category: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Mcp,
    Web,
}

pub fn filter_count() -> usize {
    bh_bridge::FILTERS.len()
}

pub fn failures() -> usize {
    bh_bridge::failures()
}

pub fn filter_ids() -> impl Iterator<Item = &'static str> {
    bh_bridge::ids()
}

pub fn category_name(category: Category) -> &'static str {
    match category {
        Category::Git => "git",
        Category::Build => "build",
        Category::Test => "test",
        Category::Diagnostics => "diagnostics",
        Category::PackageManager => "packages",
        Category::Search => "search",
        Category::Directory => "directory",
        Category::Infrastructure => "infrastructure",
        Category::Logs => "logs",
    }
}

pub fn category_enabled(settings: &CompactionSettings, category: Category) -> bool {
    match category {
        Category::Git => settings.compress_git,
        Category::Build => settings.compress_build,
        Category::Test => settings.compress_tests,
        Category::Diagnostics => settings.compress_diagnostics,
        Category::PackageManager => settings.compress_packages,
        Category::Search => settings.compress_search,
        Category::Directory => settings.compress_listings,
        Category::Infrastructure => settings.compress_infra,
        Category::Logs => settings.compress_logs,
    }
}

pub fn reduction_threshold(profile: CompressionProfile) -> f64 {
    match profile {
        CompressionProfile::Disabled => 1.0,
        CompressionProfile::Conservative => 0.30,
        CompressionProfile::Balanced => 0.20,
        CompressionProfile::Aggressive | CompressionProfile::Custom => 0.10,
        CompressionProfile::Maximum => 0.05,
    }
}

fn split(command: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                started = true;
                loop {
                    let next = chars.next()?;
                    if next == c {
                        break;
                    }
                    current.push(next);
                }
            }
            c if c.is_whitespace() => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            '&' if !started && tokens.is_empty() => {}
            ';' | '|' | '&' | '>' | '<' | '`' | '$' | '(' | ')' | '{' | '}' => return None,
            _ => {
                started = true;
                current.push(c);
            }
        }
    }
    if started {
        tokens.push(current);
    }
    Some(tokens)
}

fn program_name(token: &str) -> String {
    token
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(token)
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .trim_end_matches(".cmd")
        .trim_end_matches(".bat")
        .trim_end_matches(".com")
        .trim_end_matches(".ps1")
        .to_string()
}

fn skip_options<'a>(args: &'a [String], takes_value: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--" {
            out.extend(args[index + 1..].iter().map(String::as_str));
            break;
        }
        if takes_value.contains(&arg) {
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        out.push(arg);
        index += 1;
    }
    out
}

const CARGO_VALUE_FLAGS: &[&str] = &[
    "--manifest-path",
    "-p",
    "--package",
    "--features",
    "-F",
    "--target",
    "--profile",
    "-j",
    "--jobs",
    "-Z",
    "--config",
    "--color",
    "--message-format",
    "--target-dir",
    "--bin",
    "--example",
    "--test",
    "--bench",
    "--exclude",
    "--locked-flag-never",
];

const GIT_VALUE_FLAGS: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
    "--super-prefix",
];

fn cargo_filter(args: &[String]) -> Option<&'static str> {
    let positional = skip_options(args, CARGO_VALUE_FLAGS);
    match *positional.first()? {
        "test" | "t" | "nextest" | "bench" => Some("cargo-test"),
        "build" | "b" | "check" | "c" | "doc" | "d" | "fmt" | "f" | "run" | "r" => {
            Some("cargo-build")
        }
        "clippy" => Some("cargo-clippy"),
        "install" => Some("cargo-install"),
        _ => None,
    }
}

fn git_filter(args: &[String]) -> Option<&'static str> {
    let positional = skip_options(args, GIT_VALUE_FLAGS);
    let sub = *positional.first()?;
    let rest = &positional[1..];
    match sub {
        "status" => Some("git-status"),
        "diff" => Some("git-diff"),
        "log" => Some("git-log"),
        "branch" => Some("git-branch"),
        "stash" if rest.is_empty() || matches!(rest[0], "list" | "show") => Some("git-stash"),
        "worktree" if rest.is_empty() || rest[0] == "list" => Some("git-worktree"),
        _ => None,
    }
}

fn npm_filter(args: &[String]) -> Option<&'static str> {
    let positional = skip_options(args, &["--prefix", "-C", "--registry", "--cache"]);
    match *positional.first()? {
        "install" | "i" | "ci" | "add" | "update" | "up" => Some("npm"),
        _ => None,
    }
}

fn pnpm_filter(args: &[String]) -> Option<&'static str> {
    let positional = skip_options(args, &["--dir", "-C", "--filter", "-F", "--registry"]);
    match *positional.first()? {
        "install" | "i" | "add" => Some("pnpm-install"),
        _ => None,
    }
}

fn compose_filter(args: &[String]) -> Option<&'static str> {
    let positional = skip_options(args, &["-f", "--file", "-p", "--project-name", "--profile"]);
    let action = match *positional.first()? {
        "compose" => *positional.get(1)?,
        other => other,
    };
    match action {
        "ps" => Some("compose-ps"),
        "logs" => Some("compose-logs"),
        "build" => Some("compose-build"),
        _ => None,
    }
}

fn python_filter(args: &[String]) -> Option<&'static str> {
    if args.first().map(String::as_str) != Some("-m") {
        return None;
    }
    let module = args.get(1).map(String::as_str)?;
    let rest = &args[2..];
    match module {
        "pytest" => Some("pytest"),
        "mypy" => Some("mypy"),
        "ruff" => match rest.first().map(String::as_str) {
            Some("format") => Some("ruff-format"),
            Some("check") => Some("ruff-check"),
            _ => None,
        },
        _ => None,
    }
}

#[allow(clippy::too_many_lines)]
fn classify_program(program: &str, args: &[String]) -> Option<&'static str> {
    match program {
        "cargo" => cargo_filter(args),
        "git" => git_filter(args),
        "pytest" | "py.test" => Some("pytest"),
        "python" | "python3" | "py" => python_filter(args),
        "go" => {
            let positional = skip_options(args, &["-C", "-o", "-p", "-tags", "-ldflags"]);
            match *positional.first()? {
                "test" => Some("go-test"),
                "build" => Some("go-build"),
                "vet" => Some("go-vet"),
                _ => None,
            }
        }
        "tsc" => Some("tsc"),
        "vitest" | "jest" => Some("vitest"),
        "eslint" => Some("lint"),
        "npm" => npm_filter(args),
        "pnpm" => pnpm_filter(args),
        "mypy" => Some("mypy"),
        "ruff" => match skip_options(args, &["--config", "--select"]).first() {
            Some(&"format") => Some("ruff-format"),
            Some(&"check") | None => Some("ruff-check"),
            _ => None,
        },
        "sqlfluff" => match skip_options(args, &["--dialect", "-d"]).first() {
            Some(&"lint") => Some("sqlfluff-lint"),
            _ => None,
        },
        "prettier" => Some("prettier"),
        "phpunit" => Some("phpunit"),
        "pest" | "paratest" => Some("pest"),
        "ecs" => Some("ecs"),
        "phpstan" => Some("phpstan"),
        "pint" => Some("pint"),
        "ctest" => Some("ctest"),
        "deno" => match skip_options(args, &["--config", "-c"]).first() {
            Some(&"lint" | &"fmt" | &"check") => Some("deno"),
            _ => None,
        },
        "next" => (skip_options(args, &["-p", "--port"]).first() == Some(&"build"))
            .then_some("next-build"),
        "ng" => (skip_options(args, &["--configuration", "-c"]).first() == Some(&"build"))
            .then_some("ng-build"),
        "docker" | "docker-compose" | "podman" | "podman-compose" => compose_filter(args),
        "rg" | "ripgrep" | "grep" | "findstr" | "egrep" | "fgrep" => Some("grep"),
        "find" | "fd" | "fdfind" => Some("find"),
        _ => None,
    }
}

pub fn classify(command: &str) -> Option<&'static str> {
    let tokens = split(command)?;
    let mut start = 0;
    while start < tokens.len() {
        let token = &tokens[start];
        let is_assignment = token.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if is_assignment {
            start += 1;
        } else {
            break;
        }
    }
    let (program, args) = tokens.get(start..)?.split_first()?;
    let name = program_name(program);
    if matches!(name.as_str(), "npx" | "pnpx" | "bunx") {
        let positional = skip_options(args, &["-p", "--package", "--cache"]);
        let (inner, inner_args) = positional.split_first()?;
        return classify_program(
            &program_name(inner),
            &inner_args
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>(),
        );
    }
    classify_program(&name, args)
}

#[allow(clippy::cast_precision_loss)]
fn accept(original: &str, candidate: &str, threshold: f64) -> Option<String> {
    if candidate.trim().is_empty() || candidate.len() >= original.len() {
        return None;
    }
    let kept = candidate.len() as f64 / original.len() as f64;
    (1.0 - kept >= threshold).then(|| candidate.to_owned())
}

fn failure_preview_target(profile: CompressionProfile, text: &str) -> usize {
    match profile {
        CompressionProfile::Conservative => 24_576,
        CompressionProfile::Balanced => 16_384,
        CompressionProfile::Aggressive | CompressionProfile::Custom => 12_288,
        CompressionProfile::Maximum => 6_144,
        CompressionProfile::Disabled => text.len(),
    }
}

pub fn compress(
    settings: &CompactionSettings,
    tool: &str,
    command: &str,
    text: &str,
) -> Option<Compressed> {
    if settings.profile == CompressionProfile::Disabled || !settings.filter_commands {
        return None;
    }
    if text.len() < MIN_TEXT_BYTES {
        return None;
    }
    let threshold = reduction_threshold(settings.profile);
    if settings.native_filters {
        let classified = if command.trim().is_empty() {
            None
        } else {
            classify(command)
        };
        let id = classified.or_else(|| {
            settings
                .detect_commands
                .then(|| bh_bridge::auto_detect_id(text))
                .flatten()
        });
        if let Some(id) = id
            && let Some(category) = bh_bridge::category(id)
            && category_enabled(settings, category)
            && let Some(filtered) = bh_bridge::apply(id, text)
        {
            let guarded = bh_bridge::never_worse(text, filtered.as_str());
            let bounded = bound_failure(settings.profile, filtered.as_str(), guarded);
            if let Some(body) = accept(text, bounded, threshold) {
                return Some(Compressed {
                    text: body,
                    source: Source::Native,
                    filter: id,
                    category: category_name(category),
                });
            }
        }
    }
    if settings.generic_fallback
        && let Some((category, body)) = generic(tool, command, text)
        && category_enabled(settings, category)
        && let Some(body) = accept(text, &body, threshold)
    {
        return Some(Compressed {
            text: body,
            source: Source::Generic,
            filter: GENERIC_FILTER,
            category: category_name(category),
        });
    }
    None
}

fn bound_failure<'a>(profile: CompressionProfile, filtered: &'a str, guarded: &'a str) -> &'a str {
    let target = failure_preview_target(profile, filtered);
    if filtered.len() <= target {
        return guarded;
    }
    let cut = filtered.floor_char_boundary(target);
    let line = filtered[..cut].rfind('\n').map_or(cut, |at| at + 1);
    if line == 0 {
        guarded
    } else {
        &filtered[..line]
    }
}

pub fn compress_text(
    settings: &CompactionSettings,
    kind: TextKind,
    text: &str,
) -> Option<Compressed> {
    let enabled = match kind {
        TextKind::Mcp => settings.compress_mcp_text,
        TextKind::Web => settings.compress_web_text,
    };
    if !enabled || settings.profile == CompressionProfile::Disabled || !settings.filter_commands {
        return None;
    }
    if text.len() < MIN_TEXT_BYTES || !category_enabled(settings, Category::Logs) {
        return None;
    }
    let threshold = reduction_threshold(settings.profile);
    if settings.native_filters
        && let Some(filtered) = bh_bridge::apply("log", text)
    {
        let guarded = bh_bridge::never_worse(text, filtered.as_str());
        if let Some(body) = accept(text, guarded, threshold) {
            return Some(Compressed {
                text: body,
                source: Source::Native,
                filter: "log",
                category: "logs",
            });
        }
    }
    if settings.generic_fallback {
        let body = generic_repetition(text)?;
        if let Some(body) = accept(text, &body, threshold) {
            return Some(Compressed {
                text: body,
                source: Source::Generic,
                filter: GENERIC_FILTER,
                category: "logs",
            });
        }
    }
    None
}

fn check_program(name: &str, program: &str) -> bool {
    matches!(
        name,
        "test_run" | "project_check" | "verify_completion" | "diagnostics"
    ) || matches!(
        program,
        "cargo"
            | "rustc"
            | "rustup"
            | "go"
            | "pytest"
            | "py.test"
            | "python"
            | "python3"
            | "npm"
            | "npx"
            | "pnpm"
            | "yarn"
            | "bun"
            | "deno"
            | "jest"
            | "vitest"
            | "dotnet"
            | "gradle"
            | "gradlew"
            | "mvn"
            | "make"
            | "cmake"
            | "ninja"
            | "pip"
            | "pip3"
            | "uv"
            | "poetry"
            | "flutter"
            | "dart"
            | "tsc"
            | "eslint"
            | "ruff"
            | "clippy"
            | "docker"
            | "composer"
            | "bundle"
            | "swift"
            | "mix"
            | "zig"
    )
}

fn program_of(command: &str) -> String {
    let command = command.trim_start().to_ascii_lowercase();
    let command = command.strip_prefix('&').unwrap_or(&command).trim_start();
    let token = command.split_whitespace().next().unwrap_or_default();
    let token = token.split([';', '|', '&']).next().unwrap_or(token);
    let token = token.trim_matches('"').trim_matches('\'');
    program_name(token)
}

fn generic_category(tool: &str, program: &str, command: &str) -> Option<Category> {
    let lowered = command.to_ascii_lowercase();
    if tool.starts_with("git_") || program == "git" {
        return Some(Category::Git);
    }
    if matches!(tool, "grep" | "glob") || matches!(program, "rg" | "grep" | "findstr") {
        return Some(Category::Search);
    }
    if matches!(tool, "list_dir" | "tree") {
        return Some(Category::Directory);
    }
    if !check_program(tool, program) {
        return None;
    }
    if tool == "test_run"
        || matches!(
            program,
            "pytest" | "py.test" | "jest" | "vitest" | "ctest" | "phpunit"
        )
        || lowered.contains(" test")
        || lowered.ends_with(" test")
        || lowered.contains("nextest")
    {
        return Some(Category::Test);
    }
    if matches!(
        program,
        "npm"
            | "npx"
            | "pnpm"
            | "yarn"
            | "bun"
            | "pip"
            | "pip3"
            | "uv"
            | "poetry"
            | "composer"
            | "bundle"
    ) {
        return Some(Category::PackageManager);
    }
    if tool == "diagnostics"
        || matches!(program, "tsc" | "eslint" | "ruff" | "mypy" | "clippy")
        || lowered.contains("clippy")
    {
        return Some(Category::Diagnostics);
    }
    Some(Category::Build)
}

fn generic(tool: &str, command: &str, text: &str) -> Option<(Category, String)> {
    let program = program_of(command);
    let category = generic_category(tool, &program, command)?;
    let check = check_program(tool, &program);
    let git = category == Category::Git;
    let grouping = matches!(category, Category::Search | Category::Directory);
    let mut out = String::new();
    let mut skipped = 0;
    let mut previous = "";
    let mut path = "";
    let mut hunk = false;
    for line in text.lines() {
        let s = line.trim_start();
        if git && line.starts_with("@@ ") {
            hunk = true;
        }
        if git && line.starts_with("diff --git ") {
            hunk = false;
        }
        if (check
            && ((s.starts_with("test ") && s.ends_with(" ... ok"))
                || [
                    "Compiling ",
                    "Downloading ",
                    "Downloaded ",
                    "Checking ",
                    "Fresh ",
                    "Building ",
                    "Installing ",
                    "npm http fetch GET 200 ",
                    "npm timing ",
                    "PASS ",
                    "✓ ",
                    "✔ ",
                    "=== RUN   ",
                    "--- PASS: ",
                    "ok  \t",
                    "[INFO] Downloading from ",
                    "[INFO] Downloaded from ",
                ]
                .iter()
                .any(|prefix| s.starts_with(prefix))
                || (s.ends_with(" PASSED") && s.contains("::"))))
            || (git
                && ((hunk && line.starts_with(' '))
                    || s.starts_with("(use \"git ")
                    || s.starts_with("Counting objects:")
                    || s.starts_with("Receiving objects:")
                    || s.starts_with("Resolving deltas:")))
            || (check && line == previous && line.len() > 12)
        {
            skipped += 1;
            continue;
        }
        previous = line;
        if grouping
            && let Some((file, rest)) = line.split_once(':')
            && !file.is_empty()
            && rest.starts_with(|c: char| c.is_ascii_digit())
        {
            if path != file {
                out.push_str(file);
                out.push_str(":\n");
                path = file;
            }
            out.push_str(rest);
        } else {
            path = "";
            out.push_str(line);
        }
        out.push('\n');
    }
    if skipped > 0 {
        let _ = write!(
            out,
            "[{skipped} passing, progress, repeated or context lines omitted]"
        );
    }
    Some((category, out))
}

fn generic_repetition(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut previous = "";
    let mut collapsed = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        let noise = trimmed.len() >= 4
            && (trimmed
                .chars()
                .all(|c| matches!(c, '.' | '-' | '=' | '#' | '_' | '*' | ' '))
                || trimmed.contains("Downloading ")
                || trimmed.contains("Downloaded ")
                || trimmed.starts_with("Progress:")
                || trimmed.starts_with("Fetching "));
        if line == previous || noise {
            collapsed += 1;
            continue;
        }
        previous = line;
        out.push_str(line);
        out.push('\n');
    }
    if collapsed > 0 {
        let _ = write!(out, "[{collapsed} repeated or progress lines omitted]");
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> CompactionSettings {
        CompactionSettings::default()
    }

    fn cargo_test_output() -> String {
        let mut text = String::from("   Compiling serde v1.0.229\n   Compiling bh-types v1.0.0\n");
        for index in 0..400 {
            let _ = writeln!(text, "test unit::case_{index} ... ok");
        }
        text.push_str("test result: FAILED. 400 passed; 1 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1.23s\n\n");
        text.push_str("failures:\n\n---- unit::turcu_lokasyon stdout ----\n");
        text.push_str("thread 'unit::turcu_lokasyon' panicked at src/lib.rs:42:9:\n");
        text.push_str(
            "assertion `left == right` failed\n  left: \"İstanbul\"\n right: \"Ankara\"\n",
        );
        text.push_str(
            "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n",
        );
        text
    }

    #[test]
    fn native_filters_are_registered_with_unique_ids() {
        let mut ids: Vec<_> = filter_ids().collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(count, ids.len());
        assert_eq!(count, filter_count());
        assert!(count >= 40);
        for id in ids {
            assert!(bh_bridge::category(id).is_some(), "{id} has no category");
        }
    }

    #[test]
    fn cargo_test_filter_keeps_failures_and_unicode() {
        let text = cargo_test_output();
        let result = compress(&settings(), "run_shell", "cargo test --locked", &text)
            .expect("cargo test output compresses");
        assert_eq!(result.source, Source::Native);
        assert_eq!(result.filter, "cargo-test");
        assert_eq!(result.category, "test");
        assert!(result.text.contains("FAILED"));
        assert!(result.text.contains("turcu_lokasyon"));
        assert!(result.text.contains("İstanbul"));
        assert!(
            result
                .text
                .contains("test result: FAILED. 400 passed; 1 failed")
        );
        assert!(result.text.len() < text.len() / 2);
    }

    #[test]
    fn git_status_filter_drops_hint_lines() {
        let text = format!(
            "On branch main\nYour branch is ahead of 'origin/main' by 2 commits.\n\nChanges to be committed:\n  modified:   crates/bh-compress/src/lib.rs\n\nUnstaged changes:\n  deleted:    src/old.rs\n  new file:   src/new.rs\n{}\n{}",
            "(use \"git add/rm <file>...\" to update what will be committed)\n".repeat(40),
            "(use \"git restore <file>...\" to discard changes in working directory)\n".repeat(40)
        );
        let result = compress(&settings(), "run_shell", "git status", &text)
            .expect("git status output compresses");
        assert_eq!(result.filter, "git-status");
        assert!(result.text.contains("On branch main"));
        assert!(
            result
                .text
                .contains("modified:   crates/bh-compress/src/lib.rs")
        );
        assert!(result.text.contains("deleted:    src/old.rs"));
        assert!(!result.text.contains("use \"git add"));
    }

    #[test]
    fn git_diff_filter_preserves_changed_lines() {
        let mut text = String::from(
            "diff --git a/src/lib.rs b/src/lib.rs\nindex 1234567..89abcde 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,2 @@\n context line\n-removed value\n+added value\n",
        );
        for index in 0..200 {
            let _ = writeln!(
                text,
                "diff --git a/src/file_{index}.rs b/src/file_{index}.rs"
            );
            text.push_str("index aaa..bbb 100644\n--- a/src/file.rs\n+++ b/src/file.rs\n@@ -1,1 +1,1 @@\n-old\n+new\n");
        }
        let result =
            compress(&settings(), "run_shell", "git diff", &text).expect("git diff compresses");
        assert_eq!(result.filter, "git-diff");
        assert!(result.text.contains("+added value"));
        assert!(result.text.contains("-removed value"));
        assert!(result.text.len() < text.len());
    }

    #[test]
    fn grep_filter_groups_marks() {
        let mut text = String::new();
        for index in 0..300 {
            let _ = writeln!(
                text,
                "crates/bh-tools/src/lib.rs:{index}:    some matching text {index}"
            );
        }
        let result = compress(&settings(), "run_shell", "rg matching", &text)
            .expect("grep output compresses");
        assert_eq!(result.filter, "grep");
        assert_eq!(result.category, "search");
        assert!(result.text.contains("crates/bh-tools/src/lib.rs"));
        assert!(result.text.lines().count() < text.lines().count());
    }

    #[test]
    fn unsupported_command_uses_generic_fallback_only_for_known_programs() {
        let text = "Compiling a v1\n".repeat(120) + "Finished release\n";
        let result = compress(&settings(), "run_shell", "cargo build --release", &text)
            .expect("cargo output compresses");
        assert_eq!(result.filter, "cargo-build");
        let mut no_native = settings();
        no_native.native_filters = false;
        assert!(compress(&no_native, "run_shell", "cargo build --release", &text).is_some());
        assert!(compress(&settings(), "run_shell", "echo hello", &text).is_none());
    }

    #[test]
    fn disabled_profile_and_disabled_categories_skip_compression() {
        let text = cargo_test_output();
        let mut off = settings();
        off.profile = CompressionProfile::Disabled;
        assert!(compress(&off, "run_shell", "cargo test", &text).is_none());
        let mut no_tests = settings();
        no_tests.compress_tests = false;
        no_tests.generic_fallback = false;
        assert!(compress(&no_tests, "run_shell", "cargo test", &text).is_none());
        let mut no_generic = settings();
        no_generic.native_filters = false;
        no_generic.compress_tests = false;
        assert!(compress(&no_generic, "run_shell", "cargo test", &text).is_none());
    }

    #[test]
    fn small_and_empty_output_pass_through() {
        assert!(compress(&settings(), "run_shell", "cargo test", "").is_none());
        assert!(compress(&settings(), "run_shell", "cargo test", "ok\n").is_none());
        let short = "test a ... ok\n".repeat(5);
        assert!(compress(&settings(), "run_shell", "cargo test", &short).is_none());
    }

    #[allow(clippy::cast_precision_loss)]
    #[test]
    fn conservative_profile_requires_larger_reduction() {
        let text = cargo_test_output();
        let aggressive = compress(&settings(), "run_shell", "cargo test", &text);
        let mut conservative = settings();
        conservative.profile = CompressionProfile::Conservative;
        let conservative_result = compress(&conservative, "run_shell", "cargo test", &text);
        assert!(aggressive.is_some());
        let ratio = aggressive.as_ref().unwrap().text.len() as f64 / text.len() as f64;
        if let Some(result) = conservative_result {
            assert!(result.text.len() as f64 >= ratio * text.len() as f64);
        }
    }

    #[test]
    fn classify_handles_quotes_powershell_paths_and_wrappers() {
        assert_eq!(classify("cargo test --locked"), Some("cargo-test"));
        assert_eq!(
            classify("cargo -p bh-config clippy -- -D warnings"),
            Some("cargo-clippy")
        );
        assert_eq!(
            classify("& \"C:\\Program Files\\nodejs\\npm.cmd\" install"),
            Some("npm")
        );
        assert_eq!(
            classify("\"C:\\Program Files\\Git\\bin\\git.exe\" status -s"),
            Some("git-status")
        );
        assert_eq!(classify("git -C sub log --oneline"), Some("git-log"));
        assert_eq!(classify("git stash list"), Some("git-stash"));
        assert_eq!(classify("git worktree list"), Some("git-worktree"));
        assert_eq!(
            classify("$env:CARGO_TERM_COLOR='always'; cargo build"),
            None
        );
        assert_eq!(classify("cargo test | Select-Object -First 20"), None);
        assert_eq!(classify("npx tsc --noEmit"), Some("tsc"));
        assert_eq!(classify("python -m pytest -q"), Some("pytest"));
        assert_eq!(classify("python -m ruff check ."), Some("ruff-check"));
        assert_eq!(classify("RUST_LOG=debug cargo test"), Some("cargo-test"));
        assert_eq!(
            classify("docker compose logs --tail 100"),
            Some("compose-logs")
        );
        assert_eq!(classify("go vet ./..."), Some("go-vet"));
        assert_eq!(classify("Select-String -Pattern error"), None);
    }

    #[test]
    fn classify_rejects_shell_metacharacters() {
        assert_eq!(classify("cargo test && cargo build"), None);
        assert_eq!(classify("cargo test > out.txt"), None);
        assert_eq!(classify("echo $(cargo test)"), None);
        assert_eq!(classify("\"unterminated"), None);
    }

    #[test]
    fn crlf_and_ansi_output_is_compressed_cleanly() {
        let mut text = String::from("\u{1b}[32mtest a ... ok\u{1b}[0m\r\n");
        for index in 0..300 {
            let _ = write!(text, "\u{1b}[32mtest case_{index} ... ok\u{1b}[0m\r\n");
        }
        text.push_str("test result: ok. 301 passed; 0 failed\r\n");
        assert!(text.len() >= MIN_TEXT_BYTES);
        let result = compress(&settings(), "run_shell", "cargo test", &text)
            .expect("ansi output compresses");
        assert!(result.text.contains("301 passed"));
    }

    #[test]
    fn auto_detection_compresses_unlabelled_output() {
        let mut text = String::new();
        for index in 0..400 {
            let _ = writeln!(text, "src/mod_{index}.rs:{index}:fn sample_{index}() {{");
        }
        let detected = compress(&settings(), "grep", "", &text);
        assert_eq!(detected.as_ref().map(|r| r.filter), Some("grep"));
        let mut no_detect = settings();
        no_detect.detect_commands = false;
        no_detect.generic_fallback = false;
        assert!(compress(&no_detect, "grep", "", &text).is_none());
    }

    #[test]
    fn text_results_use_log_filter_and_respect_toggles() {
        let text = "2026-12-29T10:00:00Z INFO step completed\n".repeat(200);
        let mcp = compress_text(&settings(), TextKind::Mcp, &text)
            .expect("repetitive mcp text compresses");
        assert_eq!(mcp.category, "logs");
        let mut off = settings();
        off.compress_mcp_text = false;
        assert!(compress_text(&off, TextKind::Mcp, &text).is_none());
    }

    #[test]
    fn settings_round_trip_and_old_files_migrate() {
        let mut custom = settings();
        custom.profile = CompressionProfile::Custom;
        custom.compress_diagnostics = false;
        let json = serde_json::to_string(&custom).expect("serialize");
        let back: CompactionSettings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, custom);
        let old: CompactionSettings =
            serde_json::from_str("{\"previewBytes\":4096}").expect("old file");
        assert_eq!(old.preview_bytes, 4096);
        assert_eq!(old.profile, CompressionProfile::Custom);
        assert_eq!(
            CompactionSettings::default().profile,
            CompressionProfile::Aggressive
        );
        assert!(old.native_filters);
    }
}
