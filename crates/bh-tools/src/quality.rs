use std::{path::Path, time::Duration};

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{ToolContext, guard::ToolError, string_arg};

const TIMEOUT: Duration = Duration::from_mins(15);
const MAX_OUTPUT_CHARS: usize = 30_000;
const HEAD_CHARS: usize = 10_000;
const TAIL_CHARS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fmt,
    Lint,
    Test,
    Unused,
    Outdated,
}

impl Kind {
    pub fn parse(value: &str) -> Result<Self, ToolError> {
        match value {
            "fmt" => Ok(Self::Fmt),
            "lint" => Ok(Self::Lint),
            "test" => Ok(Self::Test),
            "unused" => Ok(Self::Unused),
            "outdated" => Ok(Self::Outdated),
            other => Err(ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("unknown check {other}; use fmt, lint, test, unused or outdated"),
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ecosystem {
    Rust,
    Node,
    Go,
    Python,
    Gradle,
    None,
}

fn ecosystem(root: &Path) -> Ecosystem {
    if root.join("Cargo.toml").is_file() {
        Ecosystem::Rust
    } else if root.join("build.gradle").is_file()
        || root.join("build.gradle.kts").is_file()
        || root.join("settings.gradle").is_file()
        || root.join("settings.gradle.kts").is_file()
    {
        Ecosystem::Gradle
    } else if root.join("package.json").is_file() {
        Ecosystem::Node
    } else if root.join("go.mod").is_file() {
        Ecosystem::Go
    } else if root.join("pyproject.toml").is_file() || root.join("requirements.txt").is_file() {
        Ecosystem::Python
    } else {
        Ecosystem::None
    }
}

fn gradle(root: &Path, task: &str) -> Vec<String> {
    let wrapper = if cfg!(windows) {
        "gradlew.bat"
    } else {
        "./gradlew"
    };
    if root.join(wrapper).is_file() || (cfg!(windows) && root.join("gradlew.bat").is_file()) {
        if cfg!(windows) {
            cmd(&["cmd", "/C", "gradlew.bat", task])
        } else {
            cmd(&["./gradlew", task])
        }
    } else {
        cmd(&["gradle", task])
    }
}

fn cmd(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

pub fn argv(kind: Kind, root: &Path) -> Result<Vec<String>, ToolError> {
    let ecosystem = ecosystem(root);
    match (ecosystem, kind) {
        (Ecosystem::Rust, Kind::Fmt) => Ok(cmd(&["cargo", "fmt", "--check"])),
        (Ecosystem::Rust, Kind::Lint) => Ok(cmd(&[
            "cargo",
            "clippy",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ])),
        (Ecosystem::Rust, Kind::Test) => Ok(cmd(&["cargo", "test"])),
        (Ecosystem::Rust, Kind::Unused) => {
            if crate::which("cargo-machete") {
                Ok(cmd(&["cargo", "machete"]))
            } else {
                Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    "cargo machete is not installed; install it with cargo install cargo-machete to find unused dependencies. cargo check reports unused imports in the meantime.",
                ))
            }
        }
        (Ecosystem::Rust, Kind::Outdated) => {
            if crate::which("cargo-outdated") {
                Ok(cmd(&["cargo", "outdated"]))
            } else {
                Ok(cmd(&["cargo", "update", "--dry-run"]))
            }
        }
        (Ecosystem::Node, Kind::Lint) => Ok(cmd(&["npm", "run", "lint", "--if-present"])),
        (Ecosystem::Node, Kind::Test) => Ok(cmd(&["npm", "test", "--if-present"])),
        (Ecosystem::Node, Kind::Outdated) => Ok(cmd(&["npm", "outdated"])),
        (Ecosystem::Node | Ecosystem::Python, Kind::Unused) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no unused dependency checker is configured for this project",
        )),
        (Ecosystem::Node, Kind::Fmt) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no formatter is configured for this project",
        )),
        (Ecosystem::Go, Kind::Lint) => Ok(cmd(&["go", "vet", "./..."])),
        (Ecosystem::Go, Kind::Test) => Ok(cmd(&["go", "test", "./..."])),
        (Ecosystem::Go, Kind::Outdated) => Ok(cmd(&["go", "list", "-m", "-u", "all"])),
        (Ecosystem::Go, Kind::Fmt) => Ok(cmd(&["gofmt", "-l", "."])),
        (Ecosystem::Go, Kind::Unused) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "go vet reports unused code; there is no separate unused dependency check here",
        )),
        (Ecosystem::Python, Kind::Test) => Ok(cmd(&["python", "-m", "pytest"])),
        (Ecosystem::Python, Kind::Outdated) => {
            Ok(cmd(&["python", "-m", "pip", "list", "--outdated"]))
        }
        (Ecosystem::Python, Kind::Lint) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no linter is configured for this project; add ruff or flake8 first",
        )),
        (Ecosystem::Python, Kind::Fmt) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no formatter is configured for this project; add ruff or black first",
        )),
        (Ecosystem::Gradle, Kind::Test) => Ok(gradle(root, "test")),
        (Ecosystem::Gradle, Kind::Lint) => Ok(gradle(root, "lint")),
        (Ecosystem::Gradle, Kind::Fmt) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no Gradle formatter is configured; add spotless and run spotlessCheck with run_shell",
        )),
        (Ecosystem::Gradle, Kind::Unused) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no unused dependency checker is configured for Gradle projects",
        )),
        (Ecosystem::Gradle, Kind::Outdated) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no Gradle dependency report is configured; run the dependency task with run_shell",
        )),
        (Ecosystem::None, _) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no Cargo.toml, build.gradle, package.json, go.mod, pyproject.toml or requirements.txt was found in the project",
        )),
    }
}

pub fn update_argv(root: &Path) -> Result<Vec<String>, ToolError> {
    match ecosystem(root) {
        Ecosystem::Rust => Ok(cmd(&["cargo", "update"])),
        Ecosystem::Node => Ok(cmd(&["npm", "update"])),
        Ecosystem::Go => Ok(cmd(&["go", "get", "-u", "./..."])),
        Ecosystem::Python => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "automatic updates are not supported for Python projects; update the requirements by hand",
        )),
        Ecosystem::Gradle => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "automatic updates are not supported for Gradle projects; update the versions in the build file",
        )),
        Ecosystem::None => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no Cargo.toml, build.gradle, package.json, go.mod, pyproject.toml or requirements.txt was found in the project",
        )),
    }
}

pub async fn diagnostics(context: &ToolContext<'_>) -> Result<String, ToolError> {
    let built = if context.root.join("Cargo.toml").is_file() {
        cmd(&["cargo", "check", "--message-format=short"])
    } else {
        argv(Kind::Lint, context.root)?
    };
    execute(context, &built).await
}

pub async fn check(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let kind = Kind::parse(&string_arg(args, "kind")?)?;
    let built = argv(kind, context.root)?;
    execute(context, &built).await
}

pub async fn update(context: &ToolContext<'_>) -> Result<String, ToolError> {
    let built = update_argv(context.root)?;
    execute(context, &built).await
}

async fn execute(context: &ToolContext<'_>, argv: &[String]) -> Result<String, ToolError> {
    let Some((program, rest)) = argv.split_first() else {
        return Err(ToolError::new(ErrorCode::ToolFailed, "empty command"));
    };
    let captured = match crate::exec::run(
        context,
        program,
        rest,
        &[("CARGO_TERM_COLOR", "never"), ("CI", "1")],
        TIMEOUT,
    )
    .await
    {
        Ok(captured) => captured,
        Err(crate::exec::Failure::Start(message)) => {
            return Err(ToolError::new(ErrorCode::ToolFailed, message));
        }
        Err(crate::exec::Failure::Stopped) => {
            return Err(ToolError::new(
                ErrorCode::Cancelled,
                "the check was stopped",
            ));
        }
        Err(crate::exec::Failure::TimedOut) => {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                "the check ran longer than 900 seconds and was stopped",
            ));
        }
    };
    let text = truncate(&captured.text);
    let code = captured.code.unwrap_or(-1);
    let head = argv.join(" ");
    if code == 0 {
        Ok(if text.trim().is_empty() {
            format!("{head}: exit {code}, clean")
        } else {
            format!("{head}: exit {code}\n{text}")
        })
    } else {
        Err(ToolError::new(
            ErrorCode::ToolFailed,
            format!("{head}: exit {code}\n{text}"),
        ))
    }
}

fn truncate(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return text.to_owned();
    }
    let head: String = text.chars().take(HEAD_CHARS).collect();
    let tail: String = text.chars().skip(total - TAIL_CHARS).collect();
    let omitted = total - HEAD_CHARS - TAIL_CHARS;
    format!("{head}\n[{omitted} characters omitted from the middle of the output]\n{tail}")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Kind, argv, truncate, update_argv};

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let text = format!(
            "first line\n{}\nerror: the build failed",
            "x".repeat(45_000)
        );
        let kept = truncate(&text);
        assert!(kept.starts_with("first line"));
        assert!(kept.ends_with("error: the build failed"));
        assert!(kept.contains("characters omitted from the middle of the output"));
        assert!(kept.chars().count() < 30_100);
    }

    #[test]
    fn short_output_is_kept_whole() {
        assert_eq!(truncate("error: small"), "error: small");
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        let text = "ğ".repeat(40_000);
        let kept = truncate(&text);
        assert!(kept.starts_with('ğ') && kept.ends_with('ğ'));
    }

    fn scratch() -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "bh-quality-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_rust_project_maps_every_check() {
        let root = scratch();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        assert_eq!(argv(Kind::Fmt, &root).unwrap(), ["cargo", "fmt", "--check"]);
        assert_eq!(argv(Kind::Test, &root).unwrap(), ["cargo", "test"]);
        assert!(
            argv(Kind::Lint, &root)
                .unwrap()
                .contains(&"clippy".to_owned())
        );
        assert_eq!(update_argv(&root).unwrap(), ["cargo", "update"]);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_project_without_a_manifest_is_refused() {
        let root = scratch();
        assert!(argv(Kind::Lint, &root).is_err());
        assert!(update_argv(&root).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        assert!(Kind::parse("everything").is_err());
    }

    #[test]
    fn a_node_project_maps_its_scripts() {
        let root = scratch();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        assert_eq!(
            argv(Kind::Lint, &root).unwrap(),
            ["npm", "run", "lint", "--if-present"]
        );
        assert_eq!(argv(Kind::Outdated, &root).unwrap(), ["npm", "outdated"]);
        assert_eq!(update_argv(&root).unwrap(), ["npm", "update"]);
        std::fs::remove_dir_all(root).ok();
    }
}
