use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use bh_types::ErrorCode;
use serde_json::Value;

use crate::{ToolContext, guard::ToolError, string_arg};

const TIMEOUT: Duration = Duration::from_mins(15);
const MAX_OUTPUT_CHARS: usize = 30_000;
const HEAD_CHARS: usize = 10_000;
const TAIL_CHARS: usize = 20_000;
const NESTED_DEPTH: usize = 4;
const NO_PROJECT: &str = "no project type with known checks was found here or in the subfolders. Put the command in .barry/checks.json, for example {\"test\":\"make test\"}, or run it with run_shell";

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
    Flutter,
    Dart,
    Nvgt,
    Dotnet,
    Maven,
    Php,
    Ruby,
    Elixir,
    Cmake,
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
    } else if let Ok(pubspec) = std::fs::read_to_string(root.join("pubspec.yaml")) {
        if pubspec.lines().any(|line| line.trim() == "sdk: flutter") {
            Ecosystem::Flutter
        } else {
            Ecosystem::Dart
        }
    } else if root.join("package.json").is_file() {
        Ecosystem::Node
    } else if root.join("go.mod").is_file() {
        Ecosystem::Go
    } else if root.join("pyproject.toml").is_file() || root.join("requirements.txt").is_file() {
        Ecosystem::Python
    } else if root.join("nvgt").join("run_tests.bat").is_file()
        || root.join("nvgt").join("run_tests.ps1").is_file()
        || root.join("nvgt").join("run_tests.sh").is_file()
    {
        Ecosystem::Nvgt
    } else {
        MANIFESTS
            .iter()
            .find(|(name, _)| root.join(name).is_file())
            .map_or_else(
                || {
                    if has_dotnet(root) {
                        Ecosystem::Dotnet
                    } else {
                        Ecosystem::None
                    }
                },
                |(_, found)| *found,
            )
    }
}

const MANIFESTS: [(&str, Ecosystem); 5] = [
    ("pom.xml", Ecosystem::Maven),
    ("composer.json", Ecosystem::Php),
    ("Gemfile", Ecosystem::Ruby),
    ("mix.exs", Ecosystem::Elixir),
    ("CMakeLists.txt", Ecosystem::Cmake),
];

fn has_dotnet(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry.path().extension().is_some_and(|extension| {
                ["sln", "slnx", "csproj", "fsproj", "vbproj"]
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
        })
    })
}

fn further(ecosystem: Ecosystem, kind: Kind) -> Option<Vec<String>> {
    let parts: &[&str] = match (ecosystem, kind) {
        (Ecosystem::Dotnet, Kind::Fmt) => &["dotnet", "format", "--verify-no-changes"],
        (Ecosystem::Dotnet, Kind::Lint) => &["dotnet", "build", "-warnaserror"],
        (Ecosystem::Dotnet, Kind::Test) => &["dotnet", "test"],
        (Ecosystem::Dotnet, Kind::Outdated) => &["dotnet", "list", "package", "--outdated"],
        (Ecosystem::Maven, Kind::Lint) => &["mvn", "-q", "compile"],
        (Ecosystem::Maven, Kind::Test) => &["mvn", "-q", "test"],
        (Ecosystem::Maven, Kind::Unused) => &["mvn", "dependency:analyze"],
        (Ecosystem::Maven, Kind::Outdated) => &["mvn", "versions:display-dependency-updates"],
        (Ecosystem::Php, Kind::Lint) => &["composer", "validate"],
        (Ecosystem::Php, Kind::Test) => &["composer", "test"],
        (Ecosystem::Php, Kind::Outdated) => &["composer", "outdated"],
        (Ecosystem::Ruby, Kind::Fmt | Kind::Lint) => &["bundle", "exec", "rubocop"],
        (Ecosystem::Ruby, Kind::Test) => &["bundle", "exec", "rake", "test"],
        (Ecosystem::Ruby, Kind::Outdated) => &["bundle", "outdated"],
        (Ecosystem::Elixir, Kind::Fmt) => &["mix", "format", "--check-formatted"],
        (Ecosystem::Elixir, Kind::Lint) => &["mix", "compile", "--warnings-as-errors"],
        (Ecosystem::Elixir, Kind::Test) => &["mix", "test"],
        (Ecosystem::Elixir, Kind::Unused) => &["mix", "deps.unlock", "--check-unused"],
        (Ecosystem::Elixir, Kind::Outdated) => &["mix", "hex.outdated"],
        (Ecosystem::Cmake, Kind::Lint) => &["cmake", "--build", "build"],
        (Ecosystem::Cmake, Kind::Test) => &["ctest", "--test-dir", "build", "--output-on-failure"],
        _ => return None,
    };
    Some(cmd(parts))
}

fn nested(root: &Path) -> Vec<PathBuf> {
    let options = crate::walk::Options {
        hidden: crate::walk::Hidden::Skip,
        max_depth: Some(NESTED_DEPTH),
        ..crate::walk::Options::default()
    };
    let (entries, _) = crate::walk::walk(root, root, options);
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if entry.depth() > 0
            && crate::walk::is_dir(&entry)
            && !found.iter().any(|project| path.starts_with(project))
            && !matches!(ecosystem(path), Ecosystem::None | Ecosystem::Nvgt)
        {
            found.push(path.to_path_buf());
        }
    }
    found
}

pub fn folder(root: &Path, args: &Value, kind: Option<Kind>) -> Result<PathBuf, ToolError> {
    if let Some(raw) = crate::optional_string(args, "folder")?.filter(|raw| !raw.is_empty()) {
        let chosen = crate::guard::resolve(root, &raw)?;
        if !chosen.is_dir() {
            return Err(input_error(format!("{raw} is not a folder in the project")));
        }
        return Ok(chosen);
    }
    let configured = match kind {
        Some(kind) => configured(root, kind)?.is_some(),
        None => false,
    };
    if configured || ecosystem(root) != Ecosystem::None {
        return Ok(root.to_path_buf());
    }
    let mut projects = nested(root);
    if projects.len() > 1 {
        let names: Vec<String> = projects
            .iter()
            .map(|project| {
                format!(
                    "{} ({:?})",
                    crate::relative(root, project),
                    ecosystem(project)
                )
            })
            .collect();
        return Err(input_error(format!(
            "there are several projects here: {}; set folder to the one to use",
            names.join(", ")
        )));
    }
    Ok(projects.pop().unwrap_or_else(|| root.to_path_buf()))
}

pub fn folder_of_file(root: &Path, file: &str) -> Result<PathBuf, ToolError> {
    let own = configured(root, Kind::Lint)?.is_some() || configured(root, Kind::Test)?.is_some();
    if own || ecosystem(root) != Ecosystem::None {
        return Ok(root.to_path_buf());
    }
    let base = crate::guard::resolve(root, ".")?;
    let path = crate::guard::resolve(root, file)?;
    path.ancestors()
        .skip(1)
        .take_while(|folder| folder.starts_with(&base))
        .find(|folder| ecosystem(folder) != Ecosystem::None)
        .map_or_else(
            || folder(root, &Value::Null, None),
            |project| Ok(project.to_path_buf()),
        )
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Fmt => "fmt",
        Kind::Lint => "lint",
        Kind::Test => "test",
        Kind::Unused => "unused",
        Kind::Outdated => "outdated",
    }
}

fn shell_command(command: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
    } else {
        vec!["sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

struct Configured {
    argv: Vec<String>,
    cwd: Option<String>,
}

fn configured(root: &Path, kind: Kind) -> Result<Option<Configured>, ToolError> {
    let path = crate::guard::resolve(root, ".barry/checks.json")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ToolError::new(
                ErrorCode::InvalidRequest,
                format!(".barry/checks.json cannot be read: {error}"),
            ));
        }
    };
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!(".barry/checks.json is not valid JSON: {error}"),
        )
    })?;
    let Some(entry) = value.get(kind_name(kind)) else {
        return Ok(None);
    };
    if let Value::Object(object) = entry {
        let command = object.get("command").ok_or_else(|| {
            ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!(
                    ".barry/checks.json {} needs a command next to its cwd",
                    kind_name(kind)
                ),
            )
        })?;
        let cwd = match object.get("cwd") {
            None | Some(Value::Null) => None,
            Some(Value::String(cwd)) => Some(cwd.clone()),
            Some(_) => {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    format!(
                        ".barry/checks.json {} cwd must be a string",
                        kind_name(kind)
                    ),
                ));
            }
        };
        return Ok(Some(Configured {
            argv: configured_argv(command, kind)?,
            cwd,
        }));
    }
    Ok(Some(Configured {
        argv: configured_argv(entry, kind)?,
        cwd: None,
    }))
}

fn configured_argv(entry: &Value, kind: Kind) -> Result<Vec<String>, ToolError> {
    match entry {
        Value::String(command) if !command.trim().is_empty() => Ok(shell_command(command)),
        Value::Array(items) => {
            let mut argv = Vec::with_capacity(items.len());
            for item in items {
                let part = item.as_str().ok_or_else(|| {
                    ToolError::new(
                        ErrorCode::ToolInvalidInput,
                        format!(".barry/checks.json {} must hold strings", kind_name(kind)),
                    )
                })?;
                argv.push(part.to_owned());
            }
            if argv.first().is_none_or(|program| program.trim().is_empty()) {
                return Err(ToolError::new(
                    ErrorCode::ToolInvalidInput,
                    format!(
                        ".barry/checks.json {} must hold at least one command",
                        kind_name(kind)
                    ),
                ));
            }
            Ok(argv)
        }
        _ => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!(
                ".barry/checks.json {} must be a string, an array of strings or an object with command and cwd",
                kind_name(kind)
            ),
        )),
    }
}

fn nvgt(root: &Path, kind: Kind) -> Result<Vec<String>, ToolError> {
    if kind != Kind::Test {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "NVGT projects only define a test command; run project_check with test",
        ));
    }
    let directory = root.join("nvgt");
    if cfg!(windows) {
        if directory.join("run_tests.bat").is_file() {
            return Ok(vec![
                "cmd".to_owned(),
                "/C".to_owned(),
                "nvgt\\run_tests.bat".to_owned(),
            ]);
        }
        if directory.join("run_tests.ps1").is_file() {
            return Ok(vec![
                "powershell".to_owned(),
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-File".to_owned(),
                "nvgt\\run_tests.ps1".to_owned(),
            ]);
        }
    }
    if directory.join("run_tests.sh").is_file() {
        return Ok(vec!["bash".to_owned(), "nvgt/run_tests.sh".to_owned()]);
    }
    Err(ToolError::new(
        ErrorCode::ToolInvalidInput,
        "no NVGT test runner was found; expected nvgt/run_tests.bat, nvgt/run_tests.ps1 or nvgt/run_tests.sh",
    ))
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

pub struct Plan {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
}

pub fn plan(kind: Kind, root: &Path) -> Result<Plan, ToolError> {
    if let Some(configured) = configured(root, kind)? {
        let cwd = match configured.cwd {
            Some(cwd) => {
                let resolved = crate::guard::resolve(root, &cwd)?;
                if !resolved.is_dir() {
                    return Err(ToolError::new(
                        ErrorCode::ToolInvalidInput,
                        format!(
                            ".barry/checks.json {} cwd {cwd} is not a folder in the project",
                            kind_name(kind)
                        ),
                    ));
                }
                resolved
            }
            None => root.to_path_buf(),
        };
        return Ok(Plan {
            argv: configured.argv,
            cwd,
        });
    }
    let argv = argv(kind, root)?;
    if argv.iter().any(|arg| arg == "--if-present") {
        let manifest = std::fs::read_to_string(root.join("package.json"))
            .map_err(|e| input_error(e.to_string()))?;
        let package: Value =
            serde_json::from_str(&manifest).map_err(|e| input_error(e.to_string()))?;
        if package["scripts"][kind_name(kind)]
            .as_str()
            .is_none_or(|v| v.trim().is_empty())
        {
            return Err(input_error(format!(
                "Missing npm {} script.",
                kind_name(kind)
            )));
        }
    }
    Ok(Plan {
        argv,
        cwd: root.to_path_buf(),
    })
}

pub fn argv(kind: Kind, root: &Path) -> Result<Vec<String>, ToolError> {
    if let Some(configured) = configured(root, kind)? {
        return Ok(configured.argv);
    }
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
        (Ecosystem::Gradle, Kind::Outdated) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "no Gradle dependency report is configured; run the dependency task with run_shell",
        )),
        (Ecosystem::Flutter | Ecosystem::Dart, Kind::Fmt) => Ok(cmd(&[
            "dart",
            "format",
            "--output=none",
            "--set-exit-if-changed",
            ".",
        ])),
        (Ecosystem::Flutter, Kind::Lint) => Ok(cmd(&["flutter", "analyze"])),
        (Ecosystem::Flutter, Kind::Test) => Ok(cmd(&["flutter", "test"])),
        (Ecosystem::Flutter, Kind::Outdated) => Ok(cmd(&["flutter", "pub", "outdated"])),
        (Ecosystem::Dart, Kind::Lint) => Ok(cmd(&["dart", "analyze"])),
        (Ecosystem::Dart, Kind::Test) => Ok(cmd(&["dart", "test"])),
        (Ecosystem::Dart, Kind::Outdated) => Ok(cmd(&["dart", "pub", "outdated"])),
        (Ecosystem::Nvgt, kind) => nvgt(root, kind),
        (Ecosystem::None, _) => Err(ToolError::new(ErrorCode::ToolInvalidInput, NO_PROJECT)),
        (ecosystem, kind) => further(ecosystem, kind).ok_or_else(|| {
            input_error(format!(
                "there is no usual {} command for a {ecosystem:?} project; put one in .barry/checks.json",
                kind_name(kind)
            ))
        }),
    }
}

pub fn update_argv(root: &Path) -> Result<Vec<String>, ToolError> {
    match ecosystem(root) {
        Ecosystem::Rust => Ok(cmd(&["cargo", "update"])),
        Ecosystem::Node => Ok(cmd(&["npm", "update"])),
        Ecosystem::Go => Ok(cmd(&["go", "get", "-u", "./..."])),
        Ecosystem::Flutter => Ok(cmd(&["flutter", "pub", "upgrade"])),
        Ecosystem::Dart => Ok(cmd(&["dart", "pub", "upgrade"])),
        Ecosystem::Python => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "automatic updates are not supported for Python projects; update the requirements by hand",
        )),
        Ecosystem::Gradle => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "automatic updates are not supported for Gradle projects; update the versions in the build file",
        )),
        Ecosystem::Php => Ok(cmd(&["composer", "update"])),
        Ecosystem::Ruby => Ok(cmd(&["bundle", "update"])),
        Ecosystem::Elixir => Ok(cmd(&["mix", "deps.update", "--all"])),
        Ecosystem::Nvgt | Ecosystem::Dotnet | Ecosystem::Maven | Ecosystem::Cmake => {
            Err(input_error(
                "automatic updates are not supported for this kind of project; change the versions in its project file",
            ))
        }
        Ecosystem::None => Err(ToolError::new(ErrorCode::ToolInvalidInput, NO_PROJECT)),
    }
}

pub async fn diagnostics(context: &ToolContext<'_>, root: &Path) -> Result<String, ToolError> {
    if root.join("Cargo.toml").is_file() {
        let built = cmd(&["cargo", "check", "--message-format=short"]);
        return execute(context, &built, Some(root)).await;
    }
    let kind = if configured(root, Kind::Lint)?.is_none()
        && (configured(root, Kind::Test)?.is_some() || ecosystem(root) == Ecosystem::Nvgt)
    {
        Kind::Test
    } else {
        Kind::Lint
    };
    run_plan(context, root, kind).await
}

pub async fn check(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let kind = Kind::parse(&string_arg(args, "kind")?)?;
    let root = folder(context.root, args, Some(kind))?;
    let outcome = run_plan(context, &root, kind).await;
    let base = crate::guard::resolve(context.root, ".")?;
    if root == base || root == context.root {
        return outcome;
    }
    let note = format!("[ran in {}]\n", crate::relative(context.root, &root));
    outcome
        .map(|output| format!("{note}{output}"))
        .map_err(|error| ToolError::new(error.code, format!("{note}{}", error.message)))
}

async fn run_plan(context: &ToolContext<'_>, root: &Path, kind: Kind) -> Result<String, ToolError> {
    let plan = plan(kind, root)?;
    let guessed = configured(root, kind)?.is_none();
    let result = run_command(context, &plan.argv, Some(&plan.cwd)).await?;
    let default_pytest = guessed && kind == Kind::Test && ecosystem(root) == Ecosystem::Python;
    result.into_result(default_pytest)
}

pub async fn update(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let root = folder(context.root, args, None)?;
    let built = update_argv(&root)?;
    execute(context, &built, Some(&root)).await
}

async fn execute(
    context: &ToolContext<'_>,
    argv: &[String],
    cwd: Option<&Path>,
) -> Result<String, ToolError> {
    run_command(context, argv, cwd).await?.into_result(false)
}

struct CommandResult {
    code: i32,
    output: String,
}

impl CommandResult {
    fn into_result(mut self, default_pytest: bool) -> Result<String, ToolError> {
        if self.code == 0 {
            return Ok(self.output);
        }
        if default_pytest && self.code == 5 {
            self.output.push_str(r#"
pytest collected no tests. If this project tests with something else, set the test command in .barry/checks.json, for example {"test": {"command": "runner args", "cwd": "folder"}}."#);
        }
        Err(ToolError::new(ErrorCode::ToolFailed, self.output))
    }

    fn outcome(&self) -> Value {
        serde_json::json!({
            "passed":self.code == 0,
            "exit_code":self.code,
            "detected_failures":failure_names(&self.output)
        })
    }
}

async fn run_command(
    context: &ToolContext<'_>,
    argv: &[String],
    cwd: Option<&Path>,
) -> Result<CommandResult, ToolError> {
    let Some((program, rest)) = argv.split_first() else {
        return Err(ToolError::new(ErrorCode::ToolFailed, "empty command"));
    };
    let captured = match crate::exec::run_in(
        context,
        cwd.unwrap_or(context.root),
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
    let output = if code == 0 && text.trim().is_empty() {
        format!("{head}: exit {code}, clean")
    } else {
        format!("{head}: exit {code}\n{text}")
    };
    Ok(CommandResult { code, output })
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

fn input_error(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

fn game_path(context: &ToolContext<'_>, raw: &str) -> Result<PathBuf, ToolError> {
    let path = crate::guard::resolve(context.root, raw)?;
    crate::ignore_file::refuse(context.root, &path)?;
    if !path.is_file() {
        return Err(input_error("expected an existing project file"));
    }
    Ok(path)
}

pub async fn game(
    name: &str,
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<String, ToolError> {
    let path = game_path(context, &string_arg(args, "path")?)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let debug = crate::flag_arg(args, "debug");
    let script = path.to_string_lossy().into_owned();
    let command = match (name, ext.as_str()) {
        ("game_launch", "exe") => vec![script],
        ("game_launch" | "bgt_compile", "bgt") => {
            let installed = std::env::var_os("ProgramFiles(x86)")
                .map(PathBuf::from)
                .map(|p| p.join("BGT/bgt.exe"))
                .filter(|p| p.is_file());
            let program =
                installed.map_or_else(|| "bgt".to_owned(), |p| p.to_string_lossy().into_owned());
            let arg = if name == "game_launch" {
                script
            } else {
                format!("{}{script}", if debug { "-c" } else { "-C" })
            };
            vec![program, arg]
        }
        ("nvgt_compile" | "nvgt_run" | "game_launch", "nvgt") => {
            let mut command = vec!["nvgt".into(), "-w".into(), "1".into()];
            if name == "nvgt_compile" {
                command.push(if debug { "-C".into() } else { "-c".into() });
                let platform = args["platform"].as_str().unwrap_or("auto");
                if !matches!(
                    platform,
                    "auto" | "windows" | "linux" | "mac" | "android" | "ios"
                ) {
                    return Err(input_error("unknown target platform"));
                }
                command.push(format!("-p{platform}"));
                if let Some(assets) = args.get("assets") {
                    for item in assets
                        .as_array()
                        .filter(|items| items.len() <= 64)
                        .ok_or_else(|| input_error("provide up to 64 asset paths"))?
                    {
                        let asset = game_path(
                            context,
                            item.as_str()
                                .ok_or_else(|| input_error("invalid asset path"))?,
                        )?;
                        command.extend(["-a".to_owned(), asset.to_string_lossy().into_owned()]);
                    }
                }
            }
            command.push(script);
            command
        }
        _ => {
            return Err(input_error(
                "the project file extension does not match this game tool",
            ));
        }
    };
    execute(context, &command, path.parent()).await
}

pub async fn api_search(args: &Value) -> Result<String, ToolError> {
    let query = string_arg(args, "query")?.to_lowercase();
    if query.trim().is_empty() || query.len() > 256 {
        return Err(input_error("provide a short API query"));
    }
    tokio::task::spawn_blocking(move || {
        let root = std::env::var_os("NVGT_DOCS").map_or_else(
            || PathBuf::from("C:/nvgt/nvgt_chm_extracted"),
            PathBuf::from,
        );
        let words = query.split_whitespace().collect::<Vec<_>>();
        let mut hits = Vec::new();
        for item in std::fs::read_dir(&root).map_err(|e| {
            input_error(format!(
                "set NVGT_DOCS to the extracted HTML help directory: {e}"
            ))
        })? {
            let item = item.map_err(|e| input_error(e.to_string()))?;
            let name = item.file_name().to_string_lossy().to_lowercase();
            if Path::new(&name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("htm"))
                && words.iter().all(|w| name.contains(w))
                && item.file_type().is_ok_and(|t| t.is_file())
            {
                hits.push((name.len(), item.path()));
            }
        }
        hits.sort();
        let mut output = Vec::new();
        for (_, path) in hits.into_iter().take(8) {
            if !path.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
                continue;
            }
            let html = std::fs::read_to_string(&path).map_err(|e| input_error(e.to_string()))?;
            let content = crate::web::html_to_text(&html);
            output.push(format!(
                "{}\n{}",
                path.display(),
                content.trim().chars().take(1500).collect::<String>()
            ));
        }
        if output.is_empty() {
            return Ok("No matching NVGT help pages.".to_owned());
        }
        Ok(output.join("\n\n"))
    })
    .await
    .map_err(|e| input_error(e.to_string()))?
}

fn failure_names(text: &str) -> std::collections::BTreeSet<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("test ")
                .and_then(|s| s.strip_suffix(" ... FAILED"))
                .or_else(|| {
                    line.strip_prefix("FAILED ")
                        .and_then(|s| s.split_whitespace().next())
                })
                .or_else(|| {
                    line.strip_prefix("--- FAIL: ")
                        .and_then(|s| s.split_whitespace().next())
                })
                .map(|name| name.chars().take(300).collect())
        })
        .take(128)
        .collect()
}

pub async fn tests_tool(
    name: &str,
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<String, ToolError> {
    let root = &folder(context.root, args, Some(Kind::Test))?;
    let kind = ecosystem(root);
    if matches!(name, "test_discover" | "test_coverage") {
        let command = match (name, kind) {
            ("test_discover", Ecosystem::Rust) => cmd(&["cargo", "test", "--", "--list"]),
            ("test_discover", Ecosystem::Python) => {
                cmd(&["python", "-m", "pytest", "--collect-only", "-q"])
            }
            ("test_discover", Ecosystem::Go) => cmd(&["go", "test", "-list", ".", "./..."]),
            ("test_discover", Ecosystem::Gradle) => {
                let mut command = gradle(root, "test");
                command.push("--test-dry-run".into());
                command
            }
            ("test_coverage", Ecosystem::Rust) => cmd(&["cargo", "llvm-cov", "--summary-only"]),
            ("test_coverage", Ecosystem::Python) => cmd(&[
                "python",
                "-m",
                "pytest",
                "--cov=.",
                "--cov-report=term-missing",
            ]),
            ("test_coverage", Ecosystem::Go) => cmd(&["go", "test", "-cover", "./..."]),
            _ => return Err(input_error("unsupported project test runner")),
        };
        return execute(context, &command, Some(root)).await;
    }
    let mut plan = plan(Kind::Test, root)?;
    if let Some(filter) = crate::optional_string(args, "filter")? {
        if filter.is_empty()
            || filter.starts_with('-')
            || filter.len() > 300
            || configured(root, Kind::Test)?.is_some()
        {
            return Err(input_error("invalid filter or custom test command"));
        }
        plan.argv = match kind {
            Ecosystem::Rust => vec!["cargo".into(), "test".into(), filter],
            Ecosystem::Python => vec![
                "python".into(),
                "-m".into(),
                "pytest".into(),
                "-k".into(),
                filter,
            ],
            _ => return Err(input_error("test filters require Rust or Python")),
        };
    }
    let runs = if name == "test_run" {
        1
    } else {
        crate::number_arg(args, "runs")?.unwrap_or(3).clamp(2, 5)
    };
    let mut timings = Vec::new();
    let mut outcomes = Vec::new();
    let mut last = String::new();
    let mut first_failure = None;
    let start = std::time::Instant::now();
    for _ in 0..runs {
        let before = std::time::Instant::now();
        let result = run_command(context, &plan.argv, Some(&plan.cwd)).await?;
        timings.push(before.elapsed().as_millis());
        outcomes.push(result.outcome());
        if result.code != 0 {
            first_failure.get_or_insert_with(|| result.output.clone());
        }
        last = result.output;
        if start.elapsed() >= TIMEOUT && outcomes.len() < usize::try_from(runs).unwrap_or(5) {
            return Err(ToolError::new(
                ErrorCode::ToolTimeout,
                "test repetition deadline exceeded",
            ));
        }
    }
    let mut sorted = timings.clone();
    sorted.sort_unstable();
    let median = u128::midpoint(sorted[(sorted.len() - 1) / 2], sorted[sorted.len() / 2]);
    let delta = crate::number_arg(args, "baseline_ms")?
        .map(|baseline| i128::try_from(median).unwrap_or(i128::MAX) - i128::from(baseline));
    let summary = serde_json::json!({"runs":outcomes,"inconsistent":outcomes.windows(2).any(|pair|pair[0]!=pair[1]),"durations_ms":timings,"median_ms":median,"delta_ms":delta});
    if let Some(failure) = first_failure {
        return Err(ToolError::new(
            ErrorCode::ToolFailed,
            format!("{summary}\n{failure}"),
        ));
    }
    Ok(format!("{summary}\n{last}"))
}

pub async fn process_info(
    context: &ToolContext<'_>,
    args: &Value,
    profile: bool,
) -> Result<String, ToolError> {
    if !cfg!(windows) {
        return Err(input_error("process measurements require Windows"));
    }
    let system =
        std::env::var_os("SystemRoot").ok_or_else(|| input_error("SystemRoot is not available"))?;
    let executable = PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut script = String::from(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); ",
    );
    if profile {
        let pid = crate::number_arg(args, "pid")?
            .filter(|n| *n > 0 && u32::try_from(*n).is_ok())
            .ok_or_else(|| input_error("provide a valid process ID"))?;
        let count = crate::number_arg(args, "samples")?
            .unwrap_or(3)
            .clamp(1, 100);
        let interval = crate::number_arg(args, "interval_ms")?
            .unwrap_or(1000)
            .clamp(200, 6000);
        let _ = write!(
            script,
            "$target=Get-Process -Id {pid}; $count={count}; $interval={interval}; "
        );
        script.push_str(r"
$clock=[Diagnostics.Stopwatch]::StartNew()
$lastTime=0
$lastCpu=$target.TotalProcessorTime.TotalMilliseconds
$rows=for($n=0;$n -lt $count;$n++){
    Start-Sleep -Milliseconds $interval
    $target.Refresh()
    if($target.HasExited){break}
    $now=$clock.Elapsed.TotalMilliseconds
    $cpu=$target.TotalProcessorTime.TotalMilliseconds
    [pscustomobject]@{
        elapsed_ms=[math]::Round($now)
        cpu_percent=[math]::Round(100*($cpu-$lastCpu)/($now-$lastTime),2)
        working_bytes=$target.WorkingSet64
        private_bytes=$target.PrivateMemorySize64
        threads=$target.Threads.Count
        handles=$target.HandleCount
    }
    $lastTime=$now
    $lastCpu=$cpu
}
[pscustomobject]@{pid=$target.Id;exited=$target.HasExited;samples=@($rows)} | ConvertTo-Json -Compress -Depth 4");
    } else {
        let filter = crate::optional_string(args, "filter")?.unwrap_or_default();
        if filter.len() > 128 || filter.contains('\0') {
            return Err(input_error("invalid process filter"));
        }
        let encoded = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            filter.as_bytes(),
        );
        let _ = write!(
            script,
            "$filter=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}')); "
        );
        script.push_str(r"$rows=Get-CimInstance Win32_Process -Property Name,ProcessId,ParentProcessId,WorkingSetSize | Where-Object {$_.Name.IndexOf($filter,[StringComparison]::OrdinalIgnoreCase) -ge 0} | Sort-Object WorkingSetSize -Descending | Select-Object -First 150 Name,ProcessId,ParentProcessId,WorkingSetSize; ConvertTo-Json -InputObject @($rows) -Compress");
    }
    let command = vec![
        executable.to_string_lossy().into_owned(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-Command".into(),
        script,
    ];
    let output = execute(context, &command, None).await?;
    let body = output
        .rsplit_once(": exit 0\n")
        .map(|(_, data)| data)
        .ok_or_else(|| input_error("process metrics unavailable"))?;
    serde_json::from_str::<Value>(body).map_err(|_| input_error("invalid process metrics"))?;
    Ok(body.to_owned())
}

pub(crate) async fn verification(
    name: &str,
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<String, ToolError> {
    if name == "trace_execution" {
        let path = game_path(context, &string_arg(args, "path")?)?;
        if path.extension().is_none_or(|ext| ext != "py") {
            return Err(input_error("Runtime tracing requires a Python script."));
        }
        let script = path
            .to_str()
            .ok_or_else(|| input_error("Python requires a Unicode script path."))?;
        return execute(
            context,
            &cmd(&["python", "-I", "-m", "trace", "--trace", script]),
            None,
        )
        .await;
    }
    let mut evidence = Vec::new();
    let mut passed = true;
    for kind in [Kind::Lint, Kind::Test] {
        if name == "regression_check" && kind == Kind::Lint {
            continue;
        }
        let root = folder(context.root, args, Some(kind))?;
        let plan = plan(kind, &root)?;
        let result = run_command(context, &plan.argv, Some(&plan.cwd)).await?;
        let empty = kind == Kind::Test
            && (result.output.contains("no tests ran")
                || result.output.contains("No tests found")
                || (result.output.contains("running 0 tests")
                    && !result.output.lines().any(|l| {
                        l.starts_with("running ")
                            && !l.starts_with("running 0 ")
                            && l.contains(" test")
                    })));
        passed &= result.code == 0 && !empty;
        let detected = failure_names(&result.output);
        let baseline = args["baseline_failures"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        let new_failures = detected
            .iter()
            .filter(|f| !baseline.contains(f.as_str()))
            .collect::<Vec<_>>();
        evidence.push(serde_json::json!({"check":kind_name(kind),"exit_code":result.code,"empty_suite":empty,"failure_candidates":new_failures,"output":result.output}));
    }
    let report=serde_json::json!({"checks_passed":passed,"evidence":evidence,"scope":"Executed checks only. Confirm the requested behavior separately."}).to_string();
    if passed {
        Ok(report)
    } else {
        Err(ToolError::new(ErrorCode::ToolFailed, report))
    }
}
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Kind, argv, truncate, update_argv};

    #[test]
    fn different_failure_codes_produce_distinct_outcomes() {
        let outcome = |code| {
            super::CommandResult {
                code,
                output: String::new(),
            }
            .outcome()
        };
        assert_ne!(outcome(1), outcome(2));
        assert_eq!(outcome(1)["exit_code"], 1);
        assert_eq!(outcome(2)["passed"], false);
    }

    #[test]
    fn pytest_hint_requires_the_exact_default_runner_exit_code() {
        let hint = |code, default_pytest| {
            super::CommandResult {
                code,
                output: "output mentions exit 5".to_owned(),
            }
            .into_result(default_pytest)
            .unwrap_err()
            .message
            .contains("pytest collected no tests")
        };
        assert!(hint(5, true));
        assert!(!hint(50, true));
        assert!(!hint(1, true));
        assert!(!hint(5, false));
    }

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

    #[cfg(windows)]
    #[test]
    fn an_nvgt_project_maps_test_to_the_batch_runner() {
        let root = scratch();
        std::fs::create_dir_all(root.join("nvgt")).unwrap();
        std::fs::write(root.join("nvgt").join("run_tests.bat"), "@echo off\n").unwrap();
        assert_eq!(
            argv(Kind::Test, &root).unwrap(),
            ["cmd", "/C", "nvgt\\run_tests.bat"]
        );
        assert!(argv(Kind::Lint, &root).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_checks_file_overrides_a_kind_and_rejects_bad_json() {
        let root = scratch();
        std::fs::create_dir_all(root.join(".barry")).unwrap();
        std::fs::write(
            root.join(".barry").join("checks.json"),
            r#"{"test":["custom","--fast"]}"#,
        )
        .unwrap();
        assert_eq!(argv(Kind::Test, &root).unwrap(), ["custom", "--fast"]);
        std::fs::write(
            root.join(".barry").join("checks.json"),
            r#"{"test":"custom --fast"}"#,
        )
        .unwrap();
        assert_eq!(argv(Kind::Test, &root).unwrap().len(), 3);
        std::fs::write(root.join(".barry").join("checks.json"), "{").unwrap();
        assert!(argv(Kind::Test, &root).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_checks_file_can_run_a_check_from_a_subfolder() {
        let root = scratch();
        std::fs::create_dir_all(root.join(".barry")).unwrap();
        std::fs::create_dir_all(root.join("nvgt").join("tests")).unwrap();
        std::fs::write(
            root.join("requirements.txt"),
            "pytest
",
        )
        .unwrap();
        std::fs::write(
            root.join(".barry").join("checks.json"),
            r#"{"test":{"command":["runner","run_tests.nvgt"],"cwd":"nvgt/tests"}}"#,
        )
        .unwrap();
        let plan = super::plan(Kind::Test, &root).unwrap();
        assert_eq!(plan.argv, ["runner", "run_tests.nvgt"]);
        assert!(plan.cwd.ends_with("tests"));
        std::fs::write(
            root.join(".barry").join("checks.json"),
            r#"{"test":{"command":"runner","cwd":"missing"}}"#,
        )
        .unwrap();
        assert!(super::plan(Kind::Test, &root).is_err());
        std::fs::write(
            root.join(".barry").join("checks.json"),
            r#"{"test":{"cwd":"nvgt"}}"#,
        )
        .unwrap();
        assert!(super::plan(Kind::Test, &root).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn projects_in_subfolders_are_found_and_flutter_is_recognised() {
        let root = scratch();
        let app = root.join("apps").join("mobile");
        std::fs::create_dir_all(app.join("android")).unwrap();
        std::fs::write(
            app.join("pubspec.yaml"),
            "name: x\ndependencies:\n  flutter:\n    sdk: flutter\n",
        )
        .unwrap();
        std::fs::write(app.join("android").join("build.gradle"), "").unwrap();
        let none = serde_json::json!({});
        let found = super::folder(&root, &none, Some(Kind::Test)).unwrap();
        assert_eq!(found, app);
        assert_eq!(argv(Kind::Test, &found).unwrap(), ["flutter", "test"]);
        assert_eq!(argv(Kind::Lint, &found).unwrap(), ["flutter", "analyze"]);
        assert_eq!(super::plan(Kind::Test, &found).unwrap().cwd, app);
        assert_eq!(update_argv(&found).unwrap(), ["flutter", "pub", "upgrade"]);
        let api = root.join("api");
        std::fs::create_dir_all(&api).unwrap();
        std::fs::write(api.join("pubspec.yaml"), "name: y\n").unwrap();
        assert_eq!(argv(Kind::Test, &api).unwrap(), ["dart", "test"]);
        let error = super::folder(&root, &none, Some(Kind::Test)).unwrap_err();
        assert!(
            error.message.contains("api (Dart), apps/mobile (Flutter)"),
            "{}",
            error.message
        );
        let chosen = super::folder(&root, &serde_json::json!({"folder":"api"}), None).unwrap();
        assert!(chosen.ends_with("api"));
        let near = super::folder_of_file(&root, "apps/mobile/lib/main.dart").unwrap();
        assert!(near.ends_with("mobile"));
        assert!(super::folder(&root, &serde_json::json!({"folder":"../x"}), None).is_err());
        std::fs::create_dir_all(root.join(".barry")).unwrap();
        std::fs::write(
            root.join(".barry").join("checks.json"),
            r#"{"test":"custom"}"#,
        )
        .unwrap();
        assert_eq!(super::folder(&root, &none, Some(Kind::Test)).unwrap(), root);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_node_project_maps_its_scripts() {
        let root = scratch();
        std::fs::write(root.join("package.json"), "{}").unwrap();
        assert!(super::plan(Kind::Test, &root).is_err());
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts":{"test":"node test.js"}}"#,
        )
        .unwrap();
        assert!(super::plan(Kind::Test, &root).is_ok());
        assert_eq!(
            argv(Kind::Lint, &root).unwrap(),
            ["npm", "run", "lint", "--if-present"]
        );
        assert_eq!(argv(Kind::Outdated, &root).unwrap(), ["npm", "outdated"]);
        assert_eq!(update_argv(&root).unwrap(), ["npm", "update"]);
        std::fs::remove_dir_all(root).ok();
    }
    #[test]
    fn failures_are_detected_across_supported_test_formats() {
        let names = super::failure_names(
            "test a::b ... FAILED\nFAILED tests/x.py::test_x - reason\n--- FAIL: TestG (0.00s)\ntest other ... ok",
        );
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            ["TestG", "a::b", "tests/x.py::test_x"]
        );
    }
}
