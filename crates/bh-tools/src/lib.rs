use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use bh_types::{ErrorCode, ToolOrigin, ToolSpec};
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::guard::ToolError;

mod cache;
mod elevation;
mod exec;
mod git;
mod github;
mod guard;
pub mod image_fit;
mod media;
mod notebook;
mod patch;
mod preview;
mod quality;
mod read;
mod screen;
mod search;
mod shell;
mod shell_reads;
pub mod supervise;
mod syntax;
mod truncate;
mod web;
mod write;

type ReadMap = Mutex<HashMap<(String, PathBuf), [u8; 32]>>;

static READS: OnceLock<ReadMap> = OnceLock::new();
static FILE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

pub struct ToolContext<'a> {
    pub session: &'a str,
    pub scope: &'a str,
    pub root: &'a Path,
    pub shell: Shell,
    pub cancel: CancellationToken,
    pub output: Option<&'a dyn OutputSink>,
}

pub trait OutputSink: Sync {
    fn output(&self, stream: supervise::Stream, text: &str);
    fn exit(&self, code: Option<i32>, duration: std::time::Duration, truncated: bool);
}

pub use cache::{REPEATED_RANGE_NOTE, forget_scope, refers_to_earlier_output};
pub use elevation::set_enabled;
pub use shell::Shell;
pub use supervise::Stream;

pub struct ToolOutcome {
    pub content: String,
    pub is_error: bool,
    pub media: Vec<ToolMedia>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolMedia {
    pub media_type: String,
    pub data: String,
}

impl ToolOutcome {
    pub fn error(error: &ToolError) -> Self {
        Self {
            content: format!("{}: {}", error.code.as_str(), error.message),
            is_error: true,
            media: Vec::new(),
        }
    }
}

fn reads() -> &'static Mutex<HashMap<(String, PathBuf), [u8; 32]>> {
    READS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn note_read(scope: &str, path: &Path, content: &str) {
    note_digest(scope, path, content_digest(content));
}

pub(crate) fn note_digest(scope: &str, path: &Path, digest: [u8; 32]) {
    reads()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((scope.to_owned(), path.to_path_buf()), digest);
}

pub(crate) fn was_read(scope: &str, path: &Path, content: &str) -> bool {
    reads()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&(scope.to_owned(), path.to_path_buf()))
        .is_some_and(|known| *known == content_digest(content))
}

pub(crate) fn file_lock(path: &Path) -> Arc<Mutex<()>> {
    FILE_LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

pub fn reset_session(scope: &str) {
    reads()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|(known, _), _| known != scope);
}

pub fn content_digest(content: &str) -> [u8; 32] {
    Sha256::digest(content.as_bytes()).into()
}

pub(crate) fn which(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    for directory in std::env::split_paths(&path) {
        if directory.join(program).is_file() {
            return true;
        }
        if cfg!(windows) {
            for extension in ["exe", "cmd", "bat"] {
                if directory.join(format!("{program}.{extension}")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

pub fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "view_media"
            | "web_fetch"
            | "screenshot"
            | "notebook_edit"
            | "diagnostics"
            | "write_file"
            | "edit_file"
            | "multi_edit"
            | "apply_patch"
            | "list_dir"
            | "glob"
            | "grep"
            | "run_shell"
            | "question"
            | "git_init"
            | "git_status"
            | "git_diff"
            | "git_log"
            | "git_add"
            | "git_commit"
            | "git_push"
            | "git_pull"
            | "git_fetch"
            | "git_checkout"
            | "git_stash"
            | "git_remote"
            | "gh_status"
            | "gh_pr_list"
            | "gh_pr_view"
            | "gh_pr_create"
            | "gh_issue_list"
            | "gh_issue_create"
            | "gh_run_list"
            | "gh_repo_view"
            | "gh_pr_checks"
            | "gh_pr_merge"
            | "gh_pr_review"
            | "gh_run_view"
            | "gh_release_list"
            | "gh_release_create"
            | "task_background"
            | "task_output"
            | "task_stop"
            | "task_wait"
            | "task_input"
            | "todo_write"
            | "project_check"
            | "deps_update"
    )
}

pub fn is_read_only(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "view_media"
            | "diagnostics"
            | "list_dir"
            | "glob"
            | "grep"
            | "project_check"
            | "question"
            | "todo_write"
            | "task_output"
            | "task_stop"
            | "task_wait"
            | "task_input"
    ) || git::is_read_only(name)
        || (name.starts_with("gh_") && github::is_read_only(name))
}

#[allow(clippy::too_many_lines)]
pub fn builtins() -> Vec<ToolSpec> {
    [
        (
            "read_file",
            "Read numbered lines from a UTF-8 file. Defaults to 400 lines; page with offset and limit (1 based first line, up to 2000 lines) and read only the line ranges you need, for example the loc=L ranges a graph query returns. A range already read earlier in the conversation and unchanged is not sent again. For a truncated line, use the indicated char_offset to read its remainder.",
            r#"{"type":"object","properties":{"path":{"type":"string","description":"Path relative to the project root."},"offset":{"type":"integer","description":"First line to return, 1 based."},"limit":{"type":"integer","description":"How many lines to return, up to 2000."},"char_offset":{"type":"integer","description":"Zero-based character offset within the selected line; requires limit 1."}},"required":["path"],"additionalProperties":false}"#,
        ),
        (
            "view_media",
            "View an image or a short video from the project. Images: PNG, JPEG, GIF, WebP. Video: MP4, WebM, MOV. Use it for screenshots, diagrams, photos and recordings when the answer depends on what they show. Files larger than 3 MB (image) or 12 MB (video) are refused; shrink them first.",
            r#"{"type":"object","properties":{"path":{"type":"string","description":"Path relative to the project root."}},"required":["path"],"additionalProperties":false}"#,
        ),
        (
            "web_fetch",
            "Fetch a web page or text resource and return it as plain text. Use it to read documentation, changelogs, issues and articles. HTML is reduced to readable text; scripts and styles are dropped. Only public http and https addresses work: local and private network addresses are refused. The page body is cut at 2 MB and the text at about 60,000 characters.",
            r#"{"type":"object","properties":{"url":{"type":"string","description":"The full http or https address."},"max_chars":{"type":"integer","description":"Return at most this many characters (1000 to 60000)."}},"required":["url"],"additionalProperties":false}"#,
        ),
        (
            "apply_patch",
            "Change one or more files with a patch. Use this instead of several edits when the change is easier to express as a diff. The patch must start with *** Begin Patch and end with *** End Patch. Each file section starts with *** Add File: <path>, *** Update File: <path> or *** Delete File: <path>. Added lines start with +. Update sections contain hunks: a line starting with @@ (optionally followed by an anchor such as a function signature), then lines that keep their place with a leading space, removed lines with -, added lines with +. *** Move to: <path> renames an updated file. *** End of File inside a hunk means the change must be at the end of the file. Read a file before updating it. All files are checked before anything is written.",
            r#"{"type":"object","properties":{"patch":{"type":"string","description":"The complete patch text, starting with *** Begin Patch."}},"required":["patch"],"additionalProperties":false}"#,
        ),
        (
            "notebook_edit",
            "Change one cell of a Jupyter notebook (.ipynb). Read the notebook first. action is replace, insert or delete; cell is the 0-based cell number. For replace and insert give the new source; for insert give cell_type (code, markdown or raw). Replacing a code cell clears its saved output and execution count.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"cell":{"type":"integer"},"action":{"type":"string","enum":["replace","insert","delete"]},"cell_type":{"type":"string","enum":["code","markdown","raw"]},"source":{"type":"string"}},"required":["path","cell","action"],"additionalProperties":false}"#,
        ),
        (
            "diagnostics",
            "Run the project's own lint check and return only the problems that mention a file. Use it after an edit to see whether the file still compiles or passes the checker.",
            r#"{"type":"object","properties":{"path":{"type":"string","description":"File path to filter for."}},"required":["path"],"additionalProperties":false}"#,
        ),
        (
            "screenshot",
            "Take a screenshot of the screen or of one window and look at it. The picture is sent to the model. Use it to read an app, check a layout, or diagnose something visual that the files cannot show. The capture includes everything visible, so ask before capturing private content. Options: target screen (default) or window with part of its title; display picks a monitor (0 is the first); region crops the monitor; max_width limits the long edge (320 to 2048, default 1568).",
            r#"{"type":"object","properties":{"target":{"type":"string","enum":["screen","window"],"description":"Capture a whole monitor or one window."},"window":{"type":"string","description":"Part of a window title; use with target window."},"display":{"type":"integer","description":"Zero-based monitor number. Omit for the primary monitor."},"region":{"type":"object","properties":{"x":{"type":"integer"},"y":{"type":"integer"},"width":{"type":"integer"},"height":{"type":"integer"}},"required":["x","y","width","height"],"additionalProperties":false,"description":"Crop inside the chosen monitor."},"max_width":{"type":"integer","description":"Longest edge of the picture, 320 to 2048. Defaults to 1568."}},"additionalProperties":false}"#,
        ),
        (
            "write_file",
            "Create or replace a text file inside the project. Read an existing file before writing it.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false}"#,
        ),
        (
            "edit_file",
            "Replace an exact string in a file inside the project. Read the file first. For several changes to the same file use multi_edit.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["path","old_string","new_string"],"additionalProperties":false}"#,
        ),
        (
            "multi_edit",
            "Apply several exact string replacements to one file inside the project in order, all or nothing: if any edit fails nothing is written. Read the file first. Each edit sees the result of the earlier ones.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"edits":{"type":"array","minItems":1,"maxItems":100,"items":{"type":"object","properties":{"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["old_string","new_string"],"additionalProperties":false}}},"required":["path","edits"],"additionalProperties":false}"#,
        ),
        (
            "list_dir",
            "List one level of a directory inside the project, directories first.",
            r#"{"type":"object","properties":{"path":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "glob",
            "Find files inside the project by glob pattern, newest first. Skips .git, node_modules and target.",
            r#"{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"}},"required":["pattern"],"additionalProperties":false}"#,
        ),
        (
            "grep",
            "Search file contents inside the project with a regular expression.",
            r#"{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"},"include":{"type":"string","description":"Glob filter for file names."}},"required":["pattern"],"additionalProperties":false}"#,
        ),
        (
            "run_shell",
            "Run a command in the configured shell inside the project folder. Do not start background processes.",
            r#"{"type":"object","properties":{"command":{"type":"string"},"timeout_ms":{"type":"integer"}},"required":["command"],"additionalProperties":false}"#,
        ),
        (
            "question",
            "Ask the user one or more questions when you need a preference, a clarification or a decision. Each question has a short header, the full question and choices; the user can also type a custom answer. Set multiple to true when the user may choose more than one option; otherwise leave it false for a single choice. Use this instead of guessing. Do not ask for information you can find in the project.",
            r#"{"type":"object","properties":{"questions":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","properties":{"question":{"type":"string"},"header":{"type":"string"},"options":{"type":"array","minItems":1,"maxItems":10,"items":{"type":"object","properties":{"label":{"type":"string","description":"Display text (1-5 words)."},"description":{"type":"string","description":"Explanation of the choice."}},"required":["label","description"],"additionalProperties":false}},"multiple":{"type":"boolean","description":"Allow selecting more than one option."}},"required":["question","header","options"],"additionalProperties":false}}},"required":["questions"],"additionalProperties":false}"#,
        ),
        (
            "git_init",
            "Create a git repository in the project folder.",
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
        (
            "git_status",
            "Show the working tree status and the current branch.",
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
        (
            "git_diff",
            "Show unstaged or staged changes.",
            r#"{"type":"object","properties":{"staged":{"type":"boolean"},"path":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "git_log",
            "Show recent commits, one line each.",
            r#"{"type":"object","properties":{"limit":{"type":"integer"},"path":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "git_add",
            "Stage paths, or every change with all.",
            r#"{"type":"object","properties":{"paths":{"type":"array","items":{"type":"string"}},"all":{"type":"boolean"}},"additionalProperties":false}"#,
        ),
        (
            "git_commit",
            "Create a commit with the staged changes.",
            r#"{"type":"object","properties":{"message":{"type":"string"},"add_all":{"type":"boolean"}},"required":["message"],"additionalProperties":false}"#,
        ),
        (
            "git_push",
            "Push a branch to a remote.",
            r#"{"type":"object","properties":{"remote":{"type":"string"},"branch":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "git_pull",
            "Pull a branch from a remote.",
            r#"{"type":"object","properties":{"remote":{"type":"string"},"branch":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "git_fetch",
            "Fetch from a remote without merging.",
            r#"{"type":"object","properties":{"remote":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "git_checkout",
            "Switch to a branch, or create it with create.",
            r#"{"type":"object","properties":{"branch":{"type":"string"},"create":{"type":"boolean"}},"required":["branch"],"additionalProperties":false}"#,
        ),
        (
            "git_stash",
            "Push, pop, apply, list or drop a stash.",
            r#"{"type":"object","properties":{"action":{"type":"string","enum":["push","pop","apply","list","drop"]},"message":{"type":"string"}},"additionalProperties":false}"#,
        ),
        (
            "git_remote",
            "List the configured remotes.",
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
        (
            "gh_status",
            "Show whether the GitHub CLI is signed in.",
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
        (
            "gh_pr_list",
            "List pull requests of the current repository.",
            r#"{"type":"object","properties":{"state":{"type":"string","enum":["open","closed","merged","all"]},"limit":{"type":"integer"}},"additionalProperties":false}"#,
        ),
        (
            "gh_pr_view",
            "Show one pull request.",
            r#"{"type":"object","properties":{"number":{"type":"integer"}},"required":["number"],"additionalProperties":false}"#,
        ),
        (
            "gh_pr_create",
            "Open a pull request from the current branch.",
            r#"{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"},"base":{"type":"string"},"draft":{"type":"boolean"}},"required":["title"],"additionalProperties":false}"#,
        ),
        (
            "gh_issue_list",
            "List issues of the current repository.",
            r#"{"type":"object","properties":{"state":{"type":"string","enum":["open","closed","all"]},"limit":{"type":"integer"}},"additionalProperties":false}"#,
        ),
        (
            "gh_issue_create",
            "Open an issue.",
            r#"{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"required":["title"],"additionalProperties":false}"#,
        ),
        (
            "gh_run_list",
            "List recent GitHub Actions runs.",
            r#"{"type":"object","properties":{"limit":{"type":"integer"}},"additionalProperties":false}"#,
        ),
        (
            "gh_repo_view",
            "Show the current repository.",
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
        (
            "gh_pr_checks",
            "Show the checks of a pull request.",
            r#"{"type":"object","properties":{"number":{"type":"integer"}},"required":["number"],"additionalProperties":false}"#,
        ),
        (
            "gh_pr_merge",
            "Merge a pull request.",
            r#"{"type":"object","properties":{"number":{"type":"integer"},"method":{"type":"string","enum":["squash","merge","rebase"]},"delete_branch":{"type":"boolean"}},"required":["number"],"additionalProperties":false}"#,
        ),
        (
            "gh_pr_review",
            "Approve, comment on or request changes on a pull request.",
            r#"{"type":"object","properties":{"number":{"type":"integer"},"action":{"type":"string","enum":["approve","comment","request-changes"]},"body":{"type":"string"}},"required":["number","action"],"additionalProperties":false}"#,
        ),
        (
            "gh_run_view",
            "Show one GitHub Actions run.",
            r#"{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"],"additionalProperties":false}"#,
        ),
        (
            "gh_release_list",
            "List releases of the current repository.",
            r#"{"type":"object","properties":{"limit":{"type":"integer"}},"additionalProperties":false}"#,
        ),
        (
            "gh_release_create",
            "Create a release.",
            r#"{"type":"object","properties":{"tag":{"type":"string"},"title":{"type":"string"},"body":{"type":"string"},"draft":{"type":"boolean"}},"required":["tag"],"additionalProperties":false}"#,
        ),
        (
            "task_background",
            "Start a shell command in the background and get its task id. Read it with task_output and stop it with task_stop.",
            r#"{"type":"object","properties":{"command":{"type":"string"},"timeout_ms":{"type":"integer"}},"required":["command"],"additionalProperties":false}"#,
        ),
        (
            "task_output",
            "Read the recent output of a task this session started. Give its id from the task list and how many trailing bytes you want.",
            r#"{"type":"object","properties":{"task":{"type":"string"},"tail":{"type":"integer"}},"required":["task"],"additionalProperties":false}"#,
        ),
        (
            "task_stop",
            "Stop a running task this session started.",
            r#"{"type":"object","properties":{"task":{"type":"string"}},"required":["task"],"additionalProperties":false}"#,
        ),
        (
            "task_wait",
            "Wait for a background task to finish, then return its recent output. Give its id from the task list and a timeout in milliseconds. Use this instead of polling with task_output when you need the result before continuing.",
            r#"{"type":"object","properties":{"task":{"type":"string"},"timeout_ms":{"type":"integer","description":"How long to wait, 1000 to 600000 ms. Defaults to 30000."},"tail":{"type":"integer"}},"required":["task"],"additionalProperties":false}"#,
        ),
        (
            "task_input",
            "Write text to the standard input of a background task this session started. Use it for programs that wait for a line, such as a REPL or a prompt. Set newline to false to send characters without pressing Enter.",
            r#"{"type":"object","properties":{"task":{"type":"string"},"text":{"type":"string"},"newline":{"type":"boolean","description":"Add a line break after the text. Defaults to true."}},"required":["task","text"],"additionalProperties":false}"#,
        ),
        (
            "todo_write",
            "Replace the task list of this session. Up to 100 items, each up to 500 characters, with status pending, in_progress or completed.",
            r#"{"type":"object","properties":{"items":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"status":{"type":"string","enum":["pending","in_progress","completed"]}},"required":["text","status"],"additionalProperties":false}}},"required":["items"],"additionalProperties":false}"#,
        ),
        (
            "project_check",
            "Run the project's own checks: fmt, lint, test, unused dependencies or outdated dependencies.",
            r#"{"type":"object","properties":{"kind":{"type":"string","enum":["fmt","lint","test","unused","outdated"]}},"required":["kind"],"additionalProperties":false}"#,
        ),
        (
            "deps_update",
            "Update the project's dependencies to the latest allowed versions.",
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
    ]
    .into_iter()
    .map(|(name, description, schema)| ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: RawValue::from_string(schema.to_owned()).expect("the built-in schema is valid"),
        origin: ToolOrigin::Builtin,
    })
    .collect()
}

pub fn planning() -> ToolSpec {
    ToolSpec {
        name: "plan_ready".to_owned(),
        description: "Present your plan for approval. Use this only in plan mode, once you have read enough to name the files, steps and risks. The user approves or rejects it; after approval, make the changes they ask for.".to_owned(),
        input_schema: RawValue::from_string(
            r#"{"type":"object","properties":{"plan":{"type":"string","description":"The complete plan: what will change, in which files, and how you will verify it."}},"required":["plan"],"additionalProperties":false}"#
                .to_owned(),
        )
        .expect("the plan schema is valid"),
        origin: ToolOrigin::Builtin,
    }
}

pub fn resources() -> Vec<ToolSpec> {
    [
        (
            "list_mcp_resources",
            "List the resources and resource templates the connected MCP servers expose. Resources are readable data such as files, schemas or documents. Use read_mcp_resource with a uri from this list.",
            r#"{"type":"object","properties":{"server":{"type":"string","description":"Only list this server. Omit for every connected server."}},"additionalProperties":false}"#,
        ),
        (
            "read_mcp_resource",
            "Read one MCP resource by its uri. Text comes back as text; images come back as images; other binary data is described but not shown.",
            r#"{"type":"object","properties":{"server":{"type":"string"},"uri":{"type":"string"}},"required":["server","uri"],"additionalProperties":false}"#,
        ),
    ]
    .into_iter()
    .map(|(name, description, schema)| ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        input_schema: RawValue::from_string(schema.to_owned()).expect("the resource schema is valid"),
        origin: ToolOrigin::Builtin,
    })
    .collect()
}

#[allow(clippy::too_many_lines)]
pub async fn execute(name: &str, arguments: &str, context: &ToolContext<'_>) -> ToolOutcome {
    let args: Value = match serde_json::from_str(arguments) {
        Ok(args @ Value::Object(_)) => args,
        _ => {
            return ToolOutcome::error(&ToolError::new(
                ErrorCode::ToolInvalidInput,
                "the tool arguments are not a JSON object",
            ));
        }
    };
    let outcome = match name {
        "read_file" | "list_dir" | "glob" | "grep" => {
            let name = name.to_owned();
            let session = context.session.to_owned();
            let scope = context.scope.to_owned();
            let worker_args = args.clone();
            let root = context.root.to_owned();
            let shell = context.shell;
            let cancel = context.cancel.clone();
            tokio::task::spawn_blocking(move || {
                let context = ToolContext {
                    session: &session,
                    scope: &scope,
                    root: &root,
                    shell,
                    cancel,
                    output: None,
                };
                match name.as_str() {
                    "read_file" => read::read(&context, &worker_args),
                    "list_dir" => search::list_dir(&context, &worker_args),
                    "glob" => search::glob(&context, &worker_args),
                    "grep" => search::grep(&context, &worker_args),
                    _ => unreachable!(),
                }
            })
            .await
            .unwrap_or_else(|error| {
                Err(ToolError::new(
                    ErrorCode::Internal,
                    format!("tool worker failed: {error}"),
                ))
            })
        }
        "view_media" => {
            let args = args.clone();
            let session = context.session.to_owned();
            let scope = context.scope.to_owned();
            let root = context.root.to_owned();
            let shell = context.shell;
            let cancel = context.cancel.clone();
            return tokio::task::spawn_blocking(move || {
                let context = ToolContext {
                    session: &session,
                    scope: &scope,
                    root: &root,
                    shell,
                    cancel,
                    output: None,
                };
                match media::run(&context, &args) {
                    Ok(outcome) => outcome,
                    Err(error) => ToolOutcome::error(&error),
                }
            })
            .await
            .unwrap_or_else(|error| {
                ToolOutcome::error(&ToolError::new(
                    ErrorCode::Internal,
                    format!("tool worker failed: {error}"),
                ))
            });
        }
        "web_fetch" => return web::run(&args).await,
        "screenshot" => {
            let args = args.clone();
            return tokio::task::spawn_blocking(move || screen::run(&args))
                .await
                .unwrap_or_else(|error| {
                    ToolOutcome::error(&ToolError::new(
                        ErrorCode::Internal,
                        format!("the screen capture worker failed: {error}"),
                    ))
                });
        }
        "write_file" => write::write(context, &args),
        "edit_file" => write::edit(context, &args),
        "multi_edit" => write::multi_edit(context, &args),
        "apply_patch" => patch::run(context, &args),
        "notebook_edit" => notebook::run(context, &args),
        "diagnostics" => diagnostics(context, &args).await,
        "run_shell" => shell::run(context, &args).await,
        "project_check" => quality::check(context, &args).await,
        "deps_update" => quality::update(context).await,
        other if other.starts_with("git_") => git::run(other, context, &args).await,
        other if other.starts_with("gh_") => github::run(other, context, &args).await,
        other => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("there is no tool named {other}"),
        )),
    };
    match outcome {
        Ok(output) => ToolOutcome {
            content: unless_repeated(context, name, &args, output),
            is_error: false,
            media: Vec::new(),
        },
        Err(error) => ToolOutcome::error(&error),
    }
}

async fn diagnostics(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let path = string_arg(args, "path")?;
    let output = quality::check(context, &serde_json::json!({ "kind": "lint" })).await?;
    let needle = path.replace('\\', "/");
    let matched: Vec<&str> = output
        .lines()
        .filter(|line| line.replace('\\', "/").contains(&needle))
        .collect();
    if matched.is_empty() {
        let mut tail: Vec<&str> = output.lines().rev().take(40).collect();
        tail.reverse();
        return Ok(format!(
            "no diagnostics mention {path}. The end of the project check follows:\n{}",
            tail.join("\n")
        ));
    }
    Ok(matched.join("\n"))
}

fn unless_repeated(context: &ToolContext<'_>, name: &str, args: &Value, output: String) -> String {
    if !matches!(name, "list_dir" | "glob" | "grep") || output.len() < cache::MIN_REPEAT_BYTES {
        return output;
    }
    if cache::repeated_output(context.scope, format!("{name} {args}"), &output) {
        return format!(
            "{name} returned the same {} lines as the identical call earlier in this conversation; nothing has changed since, so use that earlier output.",
            output.lines().count()
        );
    }
    output
}

pub(crate) fn string_arg(args: &Value, key: &str) -> Result<String, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("{key} must be a string"),
            )
        })
}

pub(crate) fn optional_string(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!("{key} must be a string"),
        )),
    }
}

pub(crate) fn number_arg(args: &Value, key: &str) -> Result<Option<u64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!("{key} must be a positive integer"),
            )
        }),
    }
}

pub(crate) fn flag_arg(args: &Value, key: &str) -> bool {
    args.get(key).is_some_and(|value| {
        value.as_bool() == Some(true)
            || value
                .as_str()
                .is_some_and(|text| text.eq_ignore_ascii_case("true"))
            || value.as_u64() == Some(1)
    })
}

pub(crate) fn relative(root: &Path, path: &Path) -> String {
    let path = crate::guard::plain(path);
    let root = crate::guard::plain(root);
    path.strip_prefix(&root)
        .or_else(|error| {
            root.canonicalize()
                .map(|canonical| crate::guard::plain(&canonical))
                .map_or(Err(error), |canonical| path.strip_prefix(canonical))
        })
        .map_or_else(
            |_| path.display().to_string().replace('\\', "/"),
            |relative| relative.to_string_lossy().replace('\\', "/"),
        )
}

pub fn refuse_before_approval(
    name: &str,
    arguments: &str,
    root: &Path,
    shell: Shell,
) -> Option<String> {
    if name != "run_shell" && name != "task_background" {
        return None;
    }
    let value: Value = serde_json::from_str(arguments).ok()?;
    let command = value.get("command")?.as_str()?;
    shell_reads::refusal(command, root, shell.resolve())
}

pub fn preview(name: &str, arguments: &str, root: &Path) -> bh_types::ipc::ToolPreview {
    preview::of(name, arguments, root)
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    use bh_types::ErrorCode;
    use tokio_util::sync::CancellationToken;

    use super::{Shell, ToolContext, builtins, execute, note_read};
    use crate::guard::{link_leaves_the_computer, resolve};

    fn scratch() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "bh-tools-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn context(root: &Path) -> ToolContext<'_> {
        ToolContext {
            session: "test-session",
            scope: "test-scope",
            root,
            shell: Shell::Auto,
            cancel: CancellationToken::new(),
            output: None,
        }
    }

    fn clean(root: &Path) {
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_root_pattern_does_not_end_with_a_dangling_under() {
        let root = Path::new("C:/work");
        let preview = super::preview(
            "glob",
            r#"{"pattern":"**/*change*log*.txt","path":"."}"#,
            root,
        );
        assert_eq!(preview.title, "Find **/*change*log*.txt");
    }

    #[test]
    fn a_dotdot_path_outside_the_root_is_refused() {
        let root = scratch();
        let error = resolve(&root, "../escape.txt").unwrap_err();
        assert_eq!(error.code, ErrorCode::PolicyDenied);
        clean(&root);
    }

    #[test]
    fn a_dotdot_path_through_a_missing_folder_is_refused() {
        let root = scratch();
        let error = resolve(&root, "missing/../../escape.txt").unwrap_err();
        assert_ne!(error.code, ErrorCode::ToolInvalidInput);
        assert!(error.code == ErrorCode::PolicyDenied || error.code == ErrorCode::InvalidRequest);
        clean(&root);
    }

    #[cfg(windows)]
    #[test]
    fn an_absolute_path_without_the_verbatim_prefix_resolves_inside_the_project() {
        let root = scratch();
        let folder = root.join("a folder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("file.txt"), "one").unwrap();
        let plain_root = crate::guard::plain(&root);
        let absolute = plain_root.join("a folder").join("file.txt");
        let resolved = resolve(&root, &absolute.display().to_string()).unwrap();
        assert!(resolved.ends_with("file.txt"), "{resolved:?}");
        assert!(!resolved.to_string_lossy().contains("\\\\?\\"));
        assert!(resolve(&root, "../file.txt").is_err());
        clean(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_relative_shown_path_drops_the_verbatim_prefix() {
        let root = scratch();
        let folder = root.join("a folder");
        std::fs::create_dir_all(&folder).unwrap();
        let shown = super::relative(&root, &folder.join("file.txt"));
        assert_eq!(shown, "a folder/file.txt");
        clean(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_network_path_is_refused_before_it_is_opened() {
        let root = scratch();
        let error = resolve(&root, r"\\bh-unreachable.invalid\share\file.txt").unwrap_err();
        assert_eq!(error.code, ErrorCode::PolicyDenied);
        clean(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_link_to_a_network_or_device_path_is_recognised() {
        let link = Path::new(r"C:\work\app\shared");
        for target in [
            r"\\host\share",
            r"\\?\UNC\host\share\folder",
            r"\\.\pipe\name",
            r"//host/share",
            r"\\?\GLOBALROOT\Device\Mup\host\share",
        ] {
            assert!(
                link_leaves_the_computer(link, Path::new(target)),
                "{target}"
            );
        }
        for target in [
            r"C:\other",
            r"\\?\D:\data",
            r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\",
            r"\\?\Volume{0b1c2d3e-0000-0000-0000-100000000000}\data",
            r"..\sibling",
            "nested",
        ] {
            assert!(
                !link_leaves_the_computer(link, Path::new(target)),
                "{target}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_link_inside_the_root_to_a_network_share_is_refused() {
        let root = scratch();
        let made = std::os::windows::fs::symlink_dir(
            r"\\bh-unreachable.invalid\share",
            root.join("shared"),
        );
        if let Err(reason) = made {
            eprintln!("skipped: this account cannot create a symbolic link ({reason})");
            clean(&root);
            return;
        }
        let error = resolve(&root, "shared/file.txt").unwrap_err();
        assert_eq!(error.code, ErrorCode::PolicyDenied);
        assert!(error.message.contains("link"), "{}", error.message);
        clean(&root);
    }

    #[test]
    fn a_folder_without_links_is_not_refused_for_links() {
        let root = scratch();
        std::fs::create_dir_all(root.join("plain")).unwrap();
        assert!(resolve(&root, "plain/file.txt").is_ok());
        clean(&root);
    }

    #[cfg(windows)]
    #[test]
    fn an_absolute_path_in_another_spelling_of_the_root_resolves() {
        let root = scratch();
        let spelled = format!(
            "{}/notes.md",
            root.display().to_string().to_uppercase().replace('\\', "/")
        );
        let expected = crate::guard::plain(&root.canonicalize().unwrap()).join("notes.md");
        let resolved = resolve(&root, &spelled).unwrap();
        assert!(
            resolved
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected.to_string_lossy())
        );
        clean(&root);
    }

    #[test]
    fn a_path_inside_the_root_resolves() {
        let root = scratch();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        let expected = crate::guard::plain(&root.canonicalize().unwrap())
            .join("notes")
            .join("today.md");
        assert_eq!(resolve(&root, "notes/today.md").unwrap(), expected);
        clean(&root);
    }

    #[test]
    fn every_builtin_declares_a_schema() {
        let tools = builtins();
        assert_eq!(tools.len(), 49);
        assert!(tools.iter().all(|tool| !tool.description.is_empty()));
    }

    #[tokio::test]
    async fn a_write_that_breaks_brackets_is_refused() {
        let root = scratch();
        let outcome = execute(
            "write_file",
            r#"{"path":"a.rs","content":"fn main() {"}"#,
            &context(&root),
        )
        .await;
        assert!(outcome.is_error);
        assert!(!root.join("a.rs").exists());
        clean(&root);
    }

    #[tokio::test]
    async fn git_runs_natively_when_git_is_installed() {
        if !crate::which("git") {
            return;
        }
        let root = scratch();
        let init = execute("git_init", "{}", &context(&root)).await;
        assert!(!init.is_error, "{}", init.content);
        let status = execute("git_status", "{}", &context(&root)).await;
        assert!(!status.is_error, "{}", status.content);
        assert!(status.content.contains("branch") || status.content.contains("##"));
        clean(&root);
    }

    #[tokio::test]
    async fn write_file_creates_parent_directories() {
        let root = scratch();
        let outcome = execute(
            "write_file",
            r#"{"path":"a/b/note.txt","content":"hi"}"#,
            &context(&root),
        )
        .await;
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(
            std::fs::read_to_string(root.join("a/b/note.txt")).unwrap(),
            "hi"
        );
        clean(&root);
    }

    #[tokio::test]
    async fn a_write_after_the_file_changed_is_refused() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one").unwrap();
        let read = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(!read.is_error, "{}", read.content);
        std::fs::write(root.join("a.txt"), "two").unwrap();
        let outcome = execute(
            "write_file",
            r#"{"path":"a.txt","content":"three"}"#,
            &context(&root),
        )
        .await;
        assert!(outcome.is_error);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "two");
        clean(&root);
    }

    #[tokio::test]
    async fn two_concurrent_writers_cannot_overwrite_each_other_silently() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one").unwrap();
        let mut first = context(&root);
        first.scope = "child-one";
        let mut second = context(&root);
        second.scope = "child-two";
        let _ = execute("read_file", r#"{"path":"a.txt"}"#, &first).await;
        let _ = execute("read_file", r#"{"path":"a.txt"}"#, &second).await;
        let (left, right) = tokio::join!(
            execute("write_file", r#"{"path":"a.txt","content":"left"}"#, &first),
            execute(
                "write_file",
                r#"{"path":"a.txt","content":"right"}"#,
                &second
            )
        );
        let succeeded = [&left, &right]
            .iter()
            .filter(|outcome| !outcome.is_error)
            .count();
        assert_eq!(succeeded, 1, "{} / {}", left.content, right.content);
        assert!(
            left.content.contains("changed since it was read")
                || right.content.contains("changed since it was read")
        );
        clean(&root);
    }

    #[tokio::test]
    async fn edit_matches_crlf_line_endings() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one\r\ntwo\r\n").unwrap();
        let _ = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        let outcome = execute(
            "edit_file",
            r#"{"path":"a.txt","old_string":"one\ntwo","new_string":"three"}"#,
            &context(&root),
        )
        .await;
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "three\r\n"
        );
        clean(&root);
    }

    #[tokio::test]
    async fn edit_refuses_an_ambiguous_match() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "x x").unwrap();
        let _ = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        let outcome = execute(
            "edit_file",
            r#"{"path":"a.txt","old_string":"x","new_string":"y"}"#,
            &context(&root),
        )
        .await;
        assert!(outcome.is_error);
        assert!(outcome.content.contains("2 times"));
        clean(&root);
    }

    async fn read_then_multi_edit(root: &Path, file: &str, edits: &str) -> super::ToolOutcome {
        let _ = execute(
            "read_file",
            &format!(r#"{{"path":"{file}"}}"#),
            &context(root),
        )
        .await;
        execute(
            "multi_edit",
            &format!(r#"{{"path":"{file}","edits":{edits}}}"#),
            &context(root),
        )
        .await
    }

    #[tokio::test]
    async fn multi_edit_applies_every_edit_in_order_with_one_write() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one two three two").unwrap();
        let outcome = read_then_multi_edit(
            &root,
            "a.txt",
            r#"[{"old_string":"one","new_string":"1"},{"old_string":"two","new_string":"2","replace_all":true},{"old_string":"1 2","new_string":"first"}]"#,
        )
        .await;
        assert!(!outcome.is_error, "{}", outcome.content);
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "first three 2"
        );
        let again = execute(
            "edit_file",
            r#"{"path":"a.txt","old_string":"three","new_string":"3"}"#,
            &context(&root),
        )
        .await;
        assert!(!again.is_error, "{}", again.content);
        clean(&root);
    }

    #[tokio::test]
    async fn multi_edit_with_a_missing_match_writes_nothing() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one two").unwrap();
        let outcome = read_then_multi_edit(
            &root,
            "a.txt",
            r#"[{"old_string":"one","new_string":"1"},{"old_string":"absent","new_string":"x"}]"#,
        )
        .await;
        assert!(outcome.is_error);
        assert!(
            outcome.content.contains("edit 2 of 2"),
            "{}",
            outcome.content
        );
        assert!(outcome.content.contains("not found"), "{}", outcome.content);
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "one two"
        );
        clean(&root);
    }

    #[tokio::test]
    async fn multi_edit_with_an_ambiguous_match_writes_nothing() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "x x one").unwrap();
        let outcome = read_then_multi_edit(
            &root,
            "a.txt",
            r#"[{"old_string":"one","new_string":"1"},{"old_string":"x","new_string":"y"}]"#,
        )
        .await;
        assert!(outcome.is_error);
        assert!(
            outcome.content.contains("edit 2 of 2"),
            "{}",
            outcome.content
        );
        assert!(outcome.content.contains("2 times"), "{}", outcome.content);
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "x x one"
        );
        clean(&root);
    }

    #[tokio::test]
    async fn multi_edit_refuses_empty_and_malformed_edit_lists() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one").unwrap();
        for edits in [
            "[]",
            r#"[{"old_string":"","new_string":"x"}]"#,
            r#"[{"old_string":"one"}]"#,
            r#""one""#,
        ] {
            let outcome = read_then_multi_edit(&root, "a.txt", edits).await;
            assert!(outcome.is_error, "{edits}");
        }
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "one");
        clean(&root);
    }

    #[tokio::test]
    async fn multi_edit_requires_a_fresh_read() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one").unwrap();
        let unread = execute(
            "multi_edit",
            r#"{"path":"a.txt","edits":[{"old_string":"one","new_string":"1"}]}"#,
            &context(&root),
        )
        .await;
        assert!(unread.is_error);
        let _ = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        std::fs::write(root.join("a.txt"), "two").unwrap();
        let stale = execute(
            "multi_edit",
            r#"{"path":"a.txt","edits":[{"old_string":"two","new_string":"2"}]}"#,
            &context(&root),
        )
        .await;
        assert!(stale.is_error);
        assert!(stale.content.contains("read it again"), "{}", stale.content);
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "two");
        clean(&root);
    }

    #[tokio::test]
    async fn multi_edit_refuses_a_path_outside_the_project() {
        let root = scratch();
        let outcome = execute(
            "multi_edit",
            r#"{"path":"../escape.txt","edits":[{"old_string":"a","new_string":"b"}]}"#,
            &context(&root),
        )
        .await;
        assert!(outcome.is_error);
        clean(&root);
    }

    #[tokio::test]
    async fn multi_edit_that_breaks_brackets_is_refused() {
        let root = scratch();
        std::fs::write(root.join("a.rs"), "fn main() {}").unwrap();
        let outcome =
            read_then_multi_edit(&root, "a.rs", r#"[{"old_string":"{}","new_string":"{"}]"#).await;
        assert!(outcome.is_error);
        assert_eq!(
            std::fs::read_to_string(root.join("a.rs")).unwrap(),
            "fn main() {}"
        );
        clean(&root);
    }

    #[test]
    fn multi_edit_is_declared_and_points_edit_file_at_it() {
        let tools = builtins();
        let multi = tools.iter().find(|tool| tool.name == "multi_edit").unwrap();
        let schema: serde_json::Value = serde_json::from_str(multi.input_schema.get()).unwrap();
        assert_eq!(schema["required"], serde_json::json!(["path", "edits"]));
        assert_eq!(
            schema["properties"]["edits"]["items"]["required"],
            serde_json::json!(["old_string", "new_string"])
        );
        let single = tools.iter().find(|tool| tool.name == "edit_file").unwrap();
        assert!(
            single
                .description
                .contains("For several changes to the same file use multi_edit.")
        );
    }

    #[test]
    fn multi_edit_is_not_read_only_like_edit_file() {
        assert!(!super::is_read_only("multi_edit"));
        assert_eq!(
            super::is_read_only("multi_edit"),
            super::is_read_only("edit_file")
        );
    }

    #[test]
    fn multi_edit_preview_shows_the_combined_diff() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let preview = super::preview(
            "multi_edit",
            r#"{"path":"a.txt","edits":[{"old_string":"one","new_string":"1"},{"old_string":"three","new_string":"3"}]}"#,
            &root,
        );
        let shown = preview.path.clone().unwrap();
        assert!(shown.ends_with("a.txt"), "{shown}");
        assert_eq!(preview.title, format!("Edit {shown}"));
        let diff = preview.diff.unwrap();
        assert!(diff.contains("-one") && diff.contains("+1"), "{diff}");
        assert!(diff.contains("-three") && diff.contains("+3"), "{diff}");
        assert!(preview.note.is_none());
        let failing = super::preview(
            "multi_edit",
            r#"{"path":"a.txt","edits":[{"old_string":"absent","new_string":"x"}]}"#,
            &root,
        );
        assert!(failing.diff.is_none());
        assert!(failing.note.unwrap().contains("not found"));
        clean(&root);
    }

    #[tokio::test]
    async fn read_file_numbers_its_lines() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        let outcome = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(!outcome.is_error, "{}", outcome.content);
        assert!(outcome.content.contains("     1\tone"));
        assert!(outcome.content.contains("     2\ttwo"));
        clean(&root);
    }

    #[tokio::test]
    async fn read_file_pages_large_results_and_preserves_utf8() {
        use std::fmt::Write as _;
        let root = scratch();
        let mut lines = String::new();
        for n in 1..=450 {
            writeln!(lines, "line {n}").unwrap();
        }
        std::fs::write(root.join("a.txt"), lines).unwrap();
        let first = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(first.content.contains("offset 401"));
        assert!(!first.content.contains("line 401"));
        let next = execute(
            "read_file",
            r#"{"path":"a.txt","offset":401}"#,
            &context(&root),
        )
        .await;
        assert!(next.content.contains("line 401"));
        assert!(next.content.contains("line 450"));
        std::fs::write(root.join("long.txt"), "ü".repeat(40_000)).unwrap();
        let long = execute("read_file", r#"{"path":"long.txt"}"#, &context(&root)).await;
        assert!(!long.is_error);
        assert!(long.content.contains("was truncated"));
        assert!(long.content.contains("char_offset 32768"));
        let remainder = execute(
            "read_file",
            r#"{"path":"long.txt","offset":1,"limit":1,"char_offset":32768}"#,
            &context(&root),
        )
        .await;
        assert!(!remainder.is_error, "{}", remainder.content);
        assert_eq!(remainder.content.matches('ü').count(), 40_000 - 32_768);
        assert!(!remainder.content.contains("was truncated"));
        let bad = execute(
            "read_file",
            r#"{"path":"long.txt","offset":1,"limit":2,"char_offset":5}"#,
            &context(&root),
        )
        .await;
        assert!(bad.is_error);
        clean(&root);
    }

    #[tokio::test]
    async fn cancelled_search_stops_before_walking_the_project() {
        let root = scratch();
        let context = context(&root);
        context.cancel.cancel();
        for (name, args) in [
            ("list_dir", "{}"),
            ("glob", r#"{"pattern":"**/*"}"#),
            ("grep", r#"{"pattern":"x"}"#),
        ] {
            let result = execute(name, args, &context).await;
            assert!(
                result.is_error && result.content.starts_with("cancelled:"),
                "{}",
                result.content
            );
        }
        clean(&root);
    }

    #[tokio::test]
    async fn note_read_makes_a_write_allowed() {
        let root = scratch();
        let path = root.join("a.txt");
        std::fs::write(&path, "one").unwrap();
        note_read("other-session", &path, "one");
        let outcome = execute(
            "write_file",
            r#"{"path":"a.txt","content":"two"}"#,
            &context(&root),
        )
        .await;
        assert!(outcome.is_error);
        clean(&root);
    }

    fn numbered_file(root: &Path, name: &str, lines: u32) {
        use std::fmt::Write as _;
        let mut text = String::new();
        for n in 1..=lines {
            writeln!(text, "line {n}").unwrap();
        }
        std::fs::write(root.join(name), text).unwrap();
    }

    #[tokio::test]
    async fn an_unchanged_file_is_not_sent_twice_but_a_changed_one_is() {
        let root = scratch();
        numbered_file(&root, "a.txt", 20);
        let first = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(first.content.contains("line 20"));
        let again = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(!again.is_error);
        assert!(
            again.content.contains("unchanged since you read"),
            "{}",
            again.content
        );
        assert!(again.content.contains("lines 1-20"));
        assert!(!again.content.contains("line 20\n"));
        numbered_file(&root, "a.txt", 21);
        let changed = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(changed.content.contains("line 21"));
        clean(&root);
    }

    #[tokio::test]
    async fn an_overlapping_range_returns_only_the_lines_not_yet_seen() {
        let root = scratch();
        numbered_file(&root, "a.txt", 120);
        let read = |range: &'static str| {
            let root = root.clone();
            async move { execute("read_file", range, &context(&root)).await.content }
        };
        read(r#"{"path":"a.txt","offset":1,"limit":50}"#).await;
        let forward = read(r#"{"path":"a.txt","offset":30,"limit":50}"#).await;
        assert!(
            forward.contains("Lines 30-50 were read earlier in this conversation"),
            "{forward}"
        );
        assert!(forward.contains("line 51\n"));
        assert!(forward.contains("line 79\n"));
        assert!(!forward.contains("line 40\n"));
        assert!(!forward.contains("line 80\n"));
        let both = read(r#"{"path":"a.txt","offset":1,"limit":100}"#).await;
        assert!(both.contains("Lines 1-79 were read earlier"), "{both}");
        assert!(both.contains("line 80\n") && both.contains("line 100\n"));
        assert!(!both.contains("line 79\n"));
        let covered = read(r#"{"path":"a.txt","offset":10,"limit":60}"#).await;
        assert!(covered.contains("unchanged since you read"), "{covered}");
        let backward = read(r#"{"path":"a.txt","offset":90,"limit":31}"#).await;
        assert!(
            backward.contains("Lines 90-100 were read earlier"),
            "{backward}"
        );
        assert!(backward.contains("line 101\n") && backward.contains("line 120\n"));
        clean(&root);
    }

    #[tokio::test]
    async fn the_end_of_a_range_that_was_already_read_is_noted_without_a_false_continuation() {
        let root = scratch();
        numbered_file(&root, "a.txt", 100);
        execute(
            "read_file",
            r#"{"path":"a.txt","offset":60,"limit":41}"#,
            &context(&root),
        )
        .await;
        let earlier = execute(
            "read_file",
            r#"{"path":"a.txt","offset":40,"limit":41}"#,
            &context(&root),
        )
        .await
        .content;
        assert!(earlier.contains("line 59\n"), "{earlier}");
        assert!(!earlier.contains("line 60\n"));
        assert!(
            earlier.contains("Lines 60-80 were read earlier"),
            "{earlier}"
        );
        assert!(!earlier.contains("More lines available"), "{earlier}");
        clean(&root);
    }

    #[tokio::test]
    async fn a_write_that_restores_the_old_content_still_forces_a_fresh_read() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
        execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        for (from, to) in [("one", "1"), ("1", "one")] {
            let edit = execute(
                "edit_file",
                &format!(r#"{{"path":"a.txt","old_string":"{from}","new_string":"{to}"}}"#),
                &context(&root),
            )
            .await;
            assert!(!edit.is_error, "{}", edit.content);
        }
        let again = execute("read_file", r#"{"path":"a.txt"}"#, &context(&root)).await;
        assert!(again.content.contains("     1\tone"), "{}", again.content);
        clean(&root);
    }

    #[tokio::test]
    async fn separate_conversations_do_not_share_what_was_already_read() {
        let root = scratch();
        numbered_file(&root, "a.txt", 5);
        let mut first = context(&root);
        first.scope = "conversation-one";
        let mut second = context(&root);
        second.scope = "conversation-two";
        execute("read_file", r#"{"path":"a.txt"}"#, &first).await;
        let other = execute("read_file", r#"{"path":"a.txt"}"#, &second).await;
        assert!(other.content.contains("line 5"), "{}", other.content);
        super::forget_scope("conversation-one");
        let forgotten = execute("read_file", r#"{"path":"a.txt"}"#, &first).await;
        assert!(
            forgotten.content.contains("line 5"),
            "{}",
            forgotten.content
        );
        super::forget_scope("conversation-one");
        super::forget_scope("conversation-two");
        clean(&root);
    }

    #[tokio::test]
    async fn a_repeated_search_with_the_same_result_becomes_a_short_note() {
        let root = scratch();
        for n in 0..30 {
            std::fs::write(root.join(format!("file{n}.txt")), "needle here\n").unwrap();
        }
        let args = r#"{"pattern":"needle"}"#;
        let first = execute("grep", args, &context(&root)).await;
        assert!(first.content.contains("file29.txt:1"));
        let second = execute("grep", args, &context(&root)).await;
        assert!(
            second.content.contains("same 30 lines"),
            "{}",
            second.content
        );
        std::fs::write(root.join("file0.txt"), "needle changed\n").unwrap();
        let third = execute("grep", args, &context(&root)).await;
        assert!(
            third.content.contains("needle changed"),
            "{}",
            third.content
        );
        let listing = execute("glob", r#"{"pattern":"*.txt"}"#, &context(&root)).await;
        let listing_again = execute("glob", r#"{"pattern":"*.txt"}"#, &context(&root)).await;
        assert!(listing.content.contains("file1.txt"));
        assert!(
            listing_again.content.contains("same 30 lines"),
            "{}",
            listing_again.content
        );
        clean(&root);
    }

    #[tokio::test]
    async fn a_shell_command_that_only_reads_a_project_file_is_refused_with_the_right_tool() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        let outcome = execute("run_shell", r#"{"command":"cat a.txt"}"#, &context(&root)).await;
        assert!(outcome.is_error);
        assert!(outcome.content.contains("read_file"), "{}", outcome.content);
        assert!(outcome.content.contains("was not run"));
        clean(&root);
    }

    #[test]
    fn read_file_documents_paging_and_the_cached_repeat() {
        let tools = builtins();
        let read = tools.iter().find(|tool| tool.name == "read_file").unwrap();
        assert!(read.description.contains("offset and limit"));
        assert!(read.description.contains("not sent again"));
    }

    #[test]
    fn a_pure_shell_read_is_refused_before_any_approval_and_other_calls_are_not() {
        let root = scratch();
        std::fs::write(
            root.join("a.txt"),
            "one
",
        )
        .unwrap();
        let refused = super::refuse_before_approval(
            "run_shell",
            r#"{"command":"cat a.txt"}"#,
            &root,
            Shell::Auto,
        );
        assert!(refused.unwrap().contains("read_file"));
        for (name, arguments) in [
            ("run_shell", r#"{"command":"cargo build"}"#),
            ("run_shell", "not json"),
            ("read_file", r#"{"path":"a.txt"}"#),
        ] {
            assert!(super::refuse_before_approval(name, arguments, &root, Shell::Auto).is_none());
        }
        clean(&root);
    }
}
