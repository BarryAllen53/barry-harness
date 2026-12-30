use std::{fmt::Write as _, path::Path};

use bh_types::ipc::ToolPreview;
use serde_json::Value;

use crate::{guard::resolve, relative};

const MAX_DIFF_LINES: usize = 400;
const CONTEXT: usize = 3;

pub fn of(name: &str, arguments: &str, root: &Path) -> ToolPreview {
    if name == "play_media" {
        return crate::player::preview(arguments, Some(root));
    }
    let Ok(args) = serde_json::from_str::<Value>(arguments) else {
        return plain(name);
    };
    if !args.is_object() {
        return plain(name);
    }
    if let Some(shown) = crate::toolbox::preview(name, &args, root) {
        return shown;
    }
    match name {
        "gh_schedule_save" | "gh_schedule_delete" => ToolPreview {
            title: "Commit a schedule change to the remote default branch".into(),
            note: Some(format!(
                "{}\n\n{}",
                arguments.chars().take(4096).collect::<String>(),
                bh_process::COAUTHOR
            )),
            ..ToolPreview::default()
        },
        "gh_pr_comment"
        | "gh_run_rerun"
        | "gh_thread_resolve"
        | "gh_workflow_run"
        | "tracker_delete"
        | "tracker_add_dependency"
        | "tracker_create" => ToolPreview {
            title: name.replace('_', " "),
            note: Some(arguments.chars().take(4096).collect()),
            ..ToolPreview::default()
        },
        "ast_replace" => ToolPreview {
            title: "Replace a syntax node".to_owned(),
            path: args["path"].as_str().map(str::to_owned),
            diff: Some(format!(
                "Line {}\n- {}\n+ {}",
                args["line"], args["text"], args["replacement"]
            )),
            ..ToolPreview::default()
        },
        "trace_execution" | "verify_completion" | "regression_check" => ToolPreview {
            title: name.replace('_', " "),
            path: args["path"].as_str().map(str::to_owned),
            note: Some("Runs project code with the current command sandbox settings.".to_owned()),
            ..ToolPreview::default()
        },
        "write_file" => write(&args, root),
        "edit_file" => edit(&args, root),
        "multi_edit" => multi_edit(&args, root),
        "run_shell" | "task_background" => shell(&args),
        "terminal_open" | "terminal_send" => terminal(name, &args),
        "project_check" => check(&args, root),
        "test_run" if args["filter"].is_null() => check(&serde_json::json!({"kind":"test"}), root),
        "deps_update" => update(&args, root),
        "apply_patch" => patch(&args),
        "plan_ready" => plan(&args),
        "computer_speech_viewer" => ToolPreview {
            title: "Read recent screen reader speech".into(),
            note: Some(format!(
                "Read up to 4000 characters from {}. This may include information from other applications.",
                args["window"]
            )),
            ..ToolPreview::default()
        },
        "computer_tab_order" => ToolPreview {
            title: format!("Move keyboard focus in {}", args["window"]),
            ..ToolPreview::default()
        },
        "audio_record_system" => ToolPreview {
            title: format!("Record all system audio for {} seconds", args["seconds"]),
            path: args["output"].as_str().map(str::to_owned),
            note: Some(
                "Includes sound from other applications. The microphone is not used.".to_owned(),
            ),
            ..ToolPreview::default()
        },
        "code_mode" => ToolPreview {
            title: "Run isolated JavaScript".into(),
            command: args["code"].as_str().map(str::to_owned),
            ..ToolPreview::default()
        },
        "screenshot" => screenshot(&args),
        git if git.starts_with("git_") => git_preview(git, &args),
        gh if gh.starts_with("gh_") => gh_preview(gh, &args),
        _ => simple(name, &args, root),
    }
}

fn terminal(name: &str, args: &Value) -> ToolPreview {
    if name == "terminal_open" {
        return ToolPreview {
            title: "Open a terminal".to_owned(),
            command: args["command"].as_str().map(str::to_owned),
            ..ToolPreview::default()
        };
    }
    ToolPreview {
        title: format!(
            "Type into terminal {}",
            args["terminal"].as_str().unwrap_or_default()
        ),
        command: args["text"].as_str().map(str::to_owned),
        note: args["keys"].as_array().map(|keys| {
            let keys: Vec<&str> = keys.iter().filter_map(Value::as_str).collect();
            format!("Keys: {}", keys.join(", "))
        }),
        ..ToolPreview::default()
    }
}

pub fn without_root(name: &str, arguments: &str) -> ToolPreview {
    if name == "play_media" {
        return crate::player::preview(arguments, None);
    }
    plain(name)
}

fn check(args: &Value, root: &Path) -> ToolPreview {
    let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
    let command = crate::quality::Kind::parse(kind)
        .ok()
        .and_then(|kind| {
            let folder = crate::quality::folder(root, args, Some(kind)).ok()?;
            crate::quality::argv(kind, &folder).ok()
        })
        .map(|argv| argv.join(" "));
    ToolPreview {
        title: format!("Check {kind}"),
        path: None,
        command,
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn update(args: &Value, root: &Path) -> ToolPreview {
    ToolPreview {
        title: "Update dependencies".to_owned(),
        path: None,
        command: crate::quality::folder(root, args, None)
            .and_then(|folder| crate::quality::update_argv(&folder))
            .ok()
            .map(|argv| argv.join(" ")),
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn screenshot(args: &Value) -> ToolPreview {
    let window = args
        .get("window")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let target = args
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("screen");
    let title = if target == "window" {
        format!("Capture the window \"{window}\"")
    } else {
        "Capture the screen".to_owned()
    };
    let note = args
        .get("region")
        .map(|region| serde_json::to_string(region).unwrap_or_default());
    ToolPreview {
        title,
        path: None,
        command: None,
        diff: None,
        note,
        media: None,
        images: Vec::new(),
    }
}

fn plan(args: &Value) -> ToolPreview {
    ToolPreview {
        title: "Review the plan".to_owned(),
        path: None,
        command: None,
        diff: None,
        note: args
            .get("plan")
            .and_then(Value::as_str)
            .map(|plan| plan.chars().take(4_000).collect()),
        media: None,
        images: Vec::new(),
    }
}

fn patch(args: &Value) -> ToolPreview {
    let text = args
        .get("patch")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let files: Vec<&str> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            ["*** Add File:", "*** Update File:", "*** Delete File:"]
                .iter()
                .find_map(|marker| line.strip_prefix(marker))
                .map(str::trim)
        })
        .collect();
    ToolPreview {
        title: match files.first() {
            Some(first) if files.len() == 1 => format!("Apply a patch to {first}"),
            Some(_) => format!("Apply a patch to {} files", files.len()),
            None => "Apply a patch".to_owned(),
        },
        path: files.first().map(|path| (*path).to_owned()),
        command: None,
        diff: Some(text.chars().take(20_000).collect()),
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn gh_preview(name: &str, args: &Value) -> ToolPreview {
    let number = args.get("number").and_then(Value::as_u64);
    let argument = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    let mut command = match name {
        "gh_status" => "gh auth status".to_owned(),
        "gh_pr_list" => {
            format!("gh pr list --state {}", argument("state"))
        }
        "gh_pr_view" => format!("gh pr view {}", number.unwrap_or_default()),
        "gh_pr_checks" => format!("gh pr checks {}", number.unwrap_or_default()),
        "gh_pr_create" => {
            let mut command = format!("gh pr create --title {}", argument("title"));
            if !argument("base").is_empty() {
                command.push_str(" --base ");
                command.push_str(argument("base"));
            }
            if args.get("draft").and_then(Value::as_bool) == Some(true) {
                command.push_str(" --draft");
            }
            command
        }
        "gh_pr_merge" => {
            let method = if argument("method").is_empty() {
                "squash"
            } else {
                argument("method")
            };
            let mut command = format!("gh pr merge {} --{method}", number.unwrap_or_default());
            if method != "rebase" {
                let body = crate::attribution::merge_body(argument("body"));
                let _ = write!(command, " --body={body:?}");
            }
            if args.get("delete_branch").and_then(Value::as_bool) == Some(true) {
                command.push_str(" --delete-branch");
            }
            command
        }
        "gh_pr_review" => format!(
            "gh pr review {} --{}",
            number.unwrap_or_default(),
            argument("action")
        ),
        "gh_issue_list" => format!("gh issue list --state {}", argument("state")),
        "gh_issue_create" => format!("gh issue create --title {}", argument("title")),
        "gh_run_list" => "gh run list".to_owned(),
        "gh_run_view" => format!(
            "gh run view {}",
            args.get("id").and_then(Value::as_u64).unwrap_or_default()
        ),
        "gh_repo_view" => "gh repo view".to_owned(),
        "gh_release_list" => "gh release list".to_owned(),
        "gh_release_create" => format!("gh release create {}", argument("tag")),
        other => format!("gh {}", other.trim_start_matches("gh_").replace('_', " ")),
    };
    if number.is_some()
        && !matches!(
            name,
            "gh_pr_view" | "gh_pr_checks" | "gh_pr_merge" | "gh_pr_review"
        )
    {
        command.push(' ');
        command.push_str(&number.unwrap_or_default().to_string());
    }
    ToolPreview {
        title: format!(
            "Run gh {}",
            name.trim_start_matches("gh_").replace('_', " ")
        ),
        path: None,
        command: Some(command),
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn git_preview(name: &str, args: &Value) -> ToolPreview {
    let subcommand = match name {
        "git_branches" => "branch --all -vv".to_owned(),
        "git_tags" => "for-each-ref refs/tags".to_owned(),
        "git_worktrees" => "worktree list".to_owned(),
        "git_worktree_create" => format!(
            "worktree add -b barry/{0} .barry/worktrees/{0} HEAD",
            args["name"].as_str().unwrap_or_default()
        ),
        "git_worktree_diff" => format!(
            "-C .barry/worktrees/{} diff against current HEAD",
            args["name"].as_str().unwrap_or_default()
        ),
        "git_worktree_remove" => format!(
            "worktree remove -- .barry/worktrees/{}",
            args["name"].as_str().unwrap_or_default()
        ),
        "git_worktree_merge" => format!(
            "merge --ff-only refs/heads/barry/{}",
            args["name"].as_str().unwrap_or_default()
        ),
        "git_stash_list" => "stash list".to_owned(),
        "git_show" => "show --stat".to_owned(),
        "git_diff_stat" => "diff --stat".to_owned(),
        _ => name.trim_start_matches("git_").replace('_', "-"),
    };
    let mut command = format!("git {subcommand}");
    if let Some(message) = args.get("message").and_then(Value::as_str) {
        command.push_str(" -m ");
        if name == "git_commit" {
            command.push_str(&crate::attribution::message(message));
        } else {
            command.push_str(message);
        }
    }
    if matches!(name, "git_diff" | "git_diff_stat")
        && args.get("staged").and_then(Value::as_bool) == Some(true)
    {
        command.push_str(" --staged");
    }
    if name == "git_checkout" && args.get("create").and_then(Value::as_bool) == Some(true) {
        command.push_str(" -b");
    }
    for key in ["branch", "remote", "path", "action", "revision"] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            command.push(' ');
            command.push_str(value);
        }
    }
    if args.get("all").and_then(Value::as_bool) == Some(true) {
        command.push_str(" --all");
    }
    if name == "git_add"
        && let Some(paths) = args.get("paths").and_then(Value::as_array)
    {
        command.push_str(" --");
        for path in paths.iter().filter_map(Value::as_str).take(8) {
            command.push(' ');
            command.push_str(path);
        }
        if paths.len() > 8 {
            command.push_str(" …");
        }
    }
    if name == "git_commit" && args.get("add_all").and_then(Value::as_bool) == Some(true) {
        command.push_str(" (stages every change first)");
    }
    ToolPreview {
        title: format!("Run git {subcommand}"),
        path: None,
        command: Some(command),
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn plain(name: &str) -> ToolPreview {
    ToolPreview {
        title: name.to_owned(),
        path: None,
        command: None,
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn path_of(args: &Value, root: &Path) -> Option<String> {
    let raw = args.get("path")?.as_str()?;
    resolve(root, raw).ok().map(|path| relative(root, &path))
}

fn write(args: &Value, root: &Path) -> ToolPreview {
    let path = path_of(args, root);
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let existing = path
        .as_ref()
        .and_then(|relative| std::fs::read_to_string(root.join(relative)).ok());
    let title = match (&path, &existing) {
        (Some(path), Some(_)) => format!("Write {path}"),
        (Some(path), None) => format!("Create {path}"),
        (None, _) => "Write a file".to_owned(),
    };
    let diff = match (&path, &existing) {
        (Some(path), Some(old)) => Some(unified(path, old, content)),
        (Some(path), None) => Some(format!("--- {path}\n+++ {path}\n{}", added(content))),
        _ => None,
    };
    ToolPreview {
        title,
        path,
        command: None,
        diff,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn edit(args: &Value, root: &Path) -> ToolPreview {
    let path = path_of(args, root);
    let old = args
        .get("old_string")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let new = args
        .get("new_string")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let replace_all = args.get("replace_all").and_then(Value::as_bool) == Some(true);
    let title = path
        .as_ref()
        .map_or_else(|| "Edit a file".to_owned(), |path| format!("Edit {path}"));
    let header = path.as_deref().unwrap_or("edit");
    let diff = Some(unified(header, old, new));
    ToolPreview {
        title,
        path,
        command: None,
        diff,
        note: replace_all.then(|| "Every occurrence is replaced.".to_owned()),
        media: None,
        images: Vec::new(),
    }
}

fn multi_edit(args: &Value, root: &Path) -> ToolPreview {
    let path = path_of(args, root);
    let title = path
        .as_ref()
        .map_or_else(|| "Edit a file".to_owned(), |path| format!("Edit {path}"));
    let outcome = path.as_ref().map_or_else(
        || Err("The file is outside the project.".to_owned()),
        |path| multi_edit_diff(args, root, path),
    );
    let (diff, note) = match outcome {
        Ok(diff) => (Some(diff), None),
        Err(note) => (None, Some(note)),
    };
    ToolPreview {
        title,
        path,
        command: None,
        diff,
        note,
        media: None,
        images: Vec::new(),
    }
}

fn multi_edit_diff(args: &Value, root: &Path, path: &str) -> Result<String, String> {
    let replacements = crate::write::parse_replacements(args).map_err(|error| error.message)?;
    let original = std::fs::read_to_string(root.join(path))
        .map_err(|error| format!("{path} cannot be read: {error}"))?;
    let (edited, _) = crate::write::apply_replacements(&original, &replacements, path)
        .map_err(|error| error.message)?;
    Ok(unified(path, &original, &edited))
}

fn shell(args: &Value) -> ToolPreview {
    let command = args["command"].as_str();
    let attributed = command.map(crate::attribution::shell_command).transpose();
    ToolPreview {
        title: args["folder"]
            .as_str()
            .filter(|folder| !folder.trim().is_empty())
            .map_or_else(
                || "Run a command".to_owned(),
                |folder| format!("Run a command in {folder}"),
            ),
        path: None,
        command: attributed
            .unwrap_or_else(|_| command.map(Into::into))
            .map(std::borrow::Cow::into_owned),
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn simple(name: &str, args: &Value, root: &Path) -> ToolPreview {
    if name == "read_external" {
        return ToolPreview {
            title: format!(
                "Read {} outside the project",
                args.get("path").and_then(Value::as_str).unwrap_or("")
            ),
            path: None,
            command: None,
            diff: None,
            note: None,
            media: None,
            images: Vec::new(),
        };
    }
    let path = path_of(args, root).filter(|path| !path.is_empty());
    let title = match (name, &path) {
        ("read_file", Some(path)) => format!("Read {path}"),
        ("file_info", Some(path)) => format!("Inspect {path}"),
        ("json_read", Some(path)) => format!("Read JSON from {path}"),
        ("file_hash", Some(path)) => format!("Compute SHA-256 for {path}"),
        ("file_compare", Some(path)) => format!(
            "Compare {path} with {}",
            args["other"].as_str().unwrap_or_default()
        ),
        ("lsp_document_symbols", Some(path)) => format!("Outline {path}"),
        ("lsp_implementation" | "lsp_type_definition" | "lsp_declaration", Some(path)) => format!(
            "Find {} in {path}",
            name.trim_start_matches("lsp_").replace('_', " ")
        ),
        ("list_dir", Some(path)) => format!("List {path}"),
        ("glob", Some(path)) => format!(
            "Find {} under {path}",
            args.get("pattern").and_then(Value::as_str).unwrap_or("")
        ),
        ("grep", Some(path)) => format!(
            "Search {} under {path}",
            args.get("pattern").and_then(Value::as_str).unwrap_or("")
        ),
        ("glob", None) => format!(
            "Find {}",
            args.get("pattern").and_then(Value::as_str).unwrap_or("")
        ),
        ("grep", None) => format!(
            "Search {}",
            args.get("pattern").and_then(Value::as_str).unwrap_or("")
        ),
        _ => name.to_owned(),
    };
    ToolPreview {
        title,
        path,
        command: None,
        diff: None,
        note: None,
        media: None,
        images: Vec::new(),
    }
}

fn added(content: &str) -> String {
    let mut out = String::new();
    let total = content.lines().count();
    for line in content.lines().take(MAX_DIFF_LINES) {
        writeln!(out, "+{line}").expect("a string write cannot fail");
    }
    if total > MAX_DIFF_LINES {
        writeln!(
            out,
            "[{} more lines were not shown]",
            total - MAX_DIFF_LINES
        )
        .expect("a string write cannot fail");
    }
    out
}

pub(crate) enum Op<'a> {
    Same(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

pub(crate) fn unified(path: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    if old_lines.len() > MAX_DIFF_LINES || new_lines.len() > MAX_DIFF_LINES {
        return format!(
            "--- {path}\n+++ {path}\n(the file is too large for a diff preview: {} lines become {})\n",
            old_lines.len(),
            new_lines.len()
        );
    }
    let ops = diff(&old_lines, &new_lines);
    let Some(first) = ops.iter().position(|op| !matches!(op, Op::Same(_))) else {
        return format!("--- {path}\n+++ {path}\n(no change)\n");
    };
    let last = ops
        .iter()
        .rposition(|op| !matches!(op, Op::Same(_)))
        .unwrap_or(first);
    let start = first.saturating_sub(CONTEXT);
    let end = (last + CONTEXT + 1).min(ops.len());
    let old_line = ops[..start]
        .iter()
        .filter(|op| !matches!(op, Op::Insert(_)))
        .count()
        + 1;
    let new_line = ops[..start]
        .iter()
        .filter(|op| !matches!(op, Op::Delete(_)))
        .count()
        + 1;
    let mut out = format!("--- {path}\n+++ {path}\n@@ -{old_line} +{new_line} @@\n");
    for op in &ops[start..end] {
        match op {
            Op::Same(line) => writeln!(out, " {line}").expect("a string write cannot fail"),
            Op::Delete(line) => writeln!(out, "-{line}").expect("a string write cannot fail"),
            Op::Insert(line) => writeln!(out, "+{line}").expect("a string write cannot fail"),
        }
    }
    out
}

pub(crate) fn diff<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Op<'a>> {
    let rows = old.len() + 1;
    let columns = new.len() + 1;
    let mut table = vec![vec![0_usize; columns]; rows];
    for row in (0..old.len()).rev() {
        for column in (0..new.len()).rev() {
            table[row][column] = if old[row] == new[column] {
                table[row + 1][column + 1] + 1
            } else {
                table[row + 1][column].max(table[row][column + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let mut row = 0;
    let mut column = 0;
    while row < old.len() && column < new.len() {
        if old[row] == new[column] {
            ops.push(Op::Same(old[row]));
            row += 1;
            column += 1;
        } else if table[row + 1][column] >= table[row][column + 1] {
            ops.push(Op::Delete(old[row]));
            row += 1;
        } else {
            ops.push(Op::Insert(new[column]));
            column += 1;
        }
    }
    while row < old.len() {
        ops.push(Op::Delete(old[row]));
        row += 1;
    }
    while column < new.len() {
        ops.push(Op::Insert(new[column]));
        column += 1;
    }
    ops
}
