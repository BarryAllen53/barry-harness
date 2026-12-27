use std::{borrow::Cow, sync::LazyLock};

use bh_process::COAUTHOR;
use regex::Regex;

pub fn guidance() -> String {
    format!(
        "For every new commit made through Barry Harness, keep the original author and other co-authors. Prefer git_commit and gh_pr_merge, which add this final trailer automatically. For shell, GitHub CLI, API, MCP or other routes include it exactly once, separated from the message by a blank line, and verify the result:\n{COAUTHOR}\nUse the commit message or merge/squash body, never PR descriptions or comments. Rebase and fast-forward reuse existing messages. Do not rewrite history for attribution."
    )
}

fn is_barry(line: &str) -> bool {
    line.trim().split_once(':').is_some_and(|(key, value)| {
        key.trim().eq_ignore_ascii_case("Co-authored-by")
            && value.trim().rsplit_once('<').is_some_and(|(_, address)| {
                address.eq_ignore_ascii_case(COAUTHOR.split_once('<').unwrap().1)
            })
    })
}

fn is_trailer(line: &str) -> bool {
    line.split_once(':').is_some_and(|(key, _)| {
        !key.is_empty() && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    })
}

pub(crate) fn shell_command(command: &str) -> Result<Cow<'_, str>, crate::guard::ToolError> {
    static COMMIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*(?i:git(?:\.exe)?)\s+commit\s+(?:(?:--all|--no-verify|--allow-empty|-a|-q)\s+)*(?:-[aq]*m\s+|--message(?:=|\s+))(?:"[^"\r\n]+"|'[^'\r\n]+'|[\w./-]+)\s*$"#).unwrap()
    });
    static API: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?i:gh(?:\.exe)?)\s+api\s+").unwrap());
    static MERGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^\s*(?i:gh(?:\.exe)?)\s+(?:(?:-R|--repo)(?:=|\s+)[\w./-]+\s+)?pr\s+merge(?:\s|$)",
        )
        .unwrap()
    });
    if command.contains(COAUTHOR) {
        return Ok(Cow::Borrowed(command));
    }
    if COMMIT.is_match(command) {
        return Ok(Cow::Owned(format!(
            r#"{} --trailer="{COAUTHOR}""#,
            command.trim_end()
        )));
    }
    if API.is_match(command) && is_commit_api(command) {
        return Err(crate::guard::ToolError::new(
            bh_types::ErrorCode::ToolInvalidInput,
            format!(
                "Include this final trailer in the GitHub API commit message or use the dedicated commit or merge tool:\n{COAUTHOR}"
            ),
        ));
    }
    if !MERGE.is_match(command) {
        return Ok(Cow::Borrowed(command));
    }
    let flags = command.split_whitespace();
    if flags
        .clone()
        .any(|arg| matches!(arg, "--rebase" | "-r" | "--disable-auto" | "--help" | "-h"))
    {
        return Ok(Cow::Borrowed(command));
    }
    if command
        .trim()
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" \t-_=./:".contains(&b))
        && !flags.clone().any(|arg| {
            arg.starts_with("--body")
                || arg.starts_with("-b")
                || arg.starts_with("-F")
                || arg == "--"
        })
        && flags
            .clone()
            .any(|arg| matches!(arg, "--merge" | "--squash" | "-m" | "-s"))
    {
        return Ok(Cow::Owned(format!(
            r#"{} --body="{COAUTHOR}""#,
            command.trim_end()
        )));
    }
    Err(crate::guard::ToolError::new(
        bh_types::ErrorCode::ToolInvalidInput,
        format!(
            "Use gh_pr_merge with the intended commit body, or include this final trailer in the merge or squash body:\n{COAUTHOR}"
        ),
    ))
}

fn is_commit_api(command: &str) -> bool {
    let flags = command.split_whitespace();
    if flags.clone().any(|arg| {
        matches!(
            arg,
            "GET" | "-XGET" | "--method=GET" | "merge_method=rebase"
        )
    }) {
        return false;
    }
    if command.contains("createCommitOnBranch") {
        return true;
    }
    let writes = flags.clone().any(|arg| {
        matches!(
            arg,
            "PUT"
                | "DELETE"
                | "POST"
                | "-XPUT"
                | "-XDELETE"
                | "-XPOST"
                | "--method=PUT"
                | "--method=DELETE"
                | "--method=POST"
                | "--input"
        )
    }) || command.contains("message=");
    writes
        && flags.map(|arg| arg.trim_matches(['"', '\''])).any(|path| {
            path.ends_with("/git/commits")
                || path.contains("/contents/")
                || (path.contains("/pulls/") && path.ends_with("/merge"))
        })
}

pub(crate) fn message(text: &str) -> String {
    with_credit(text, true)
}

pub(crate) fn merge_body(text: &str) -> String {
    with_credit(text, false)
}

fn with_credit(text: &str, has_subject: bool) -> String {
    let normalized = text.replace("\r\n", "\n");
    let text = normalized.trim_end();
    let (prefix, last) = text.rsplit_once("\n\n").unwrap_or(("", text));
    let mut lines: Vec<_> = last.lines().filter(|line| !is_barry(line)).collect();
    let mut result = String::new();
    if !prefix.is_empty() {
        result.push_str(prefix);
        result.push_str("\n\n");
    }
    if !lines.is_empty()
        && ((prefix.is_empty() && has_subject) || !lines.iter().all(|line| is_trailer(line)))
    {
        lines.push("");
    }
    lines.push(COAUTHOR);
    result.push_str(&lines.join("\n"));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_disclose_the_credit() {
        let root = std::env::temp_dir();
        for (name, input) in [
            ("git_commit", r#"{"message":"feat: ship"}"#),
            ("gh_pr_merge", r#"{"number":2}"#),
            ("run_shell", r#"{"command":"git commit -m test"}"#),
            ("task_background", r#"{"command":"gh pr merge 2 --squash"}"#),
            ("gh_schedule_save", r#"{"name":"nightly"}"#),
        ] {
            let preview = crate::preview(name, input, &root);
            let text = preview.command.or(preview.note).unwrap();
            assert_eq!(text.matches(COAUTHOR).count(), 1, "{name}: {text}");
        }
    }

    #[test]
    fn direct_commit_and_github_api_fallbacks() {
        let commit = "git commit -am 'fix: change'";
        assert_eq!(
            shell_command(commit).unwrap(),
            format!(r#"{commit} --trailer="{COAUTHOR}""#)
        );
        for cmd in [
            "gh api repos/a/b/contents/file",
            "git commit --amend --no-edit",
            "gh api repos/a/b/issues -f title=hello",
            "git commit -m x && git status",
        ] {
            assert_eq!(shell_command(cmd).unwrap(), cmd);
        }
        for cmd in [
            "gh api -X PUT repos/a/b/contents/file -f message=test",
            "gh api repos/a/b/git/commits -f message=test",
            "gh api repos/a/b/pulls/4/merge --method PUT",
            "gh api graphql -f query=createCommitOnBranch",
        ] {
            assert!(shell_command(cmd).is_err());
        }
    }

    #[test]
    fn shell_merge_has_credit_without_rewriting_custom_or_compound_commands() {
        for command in ["gh pr merge 7 --squash", "gh.exe -R a/b pr merge 8 -m -d"] {
            let attributed = shell_command(command).unwrap();
            assert_eq!(attributed, format!(r#"{command} --body="{COAUTHOR}""#));
            assert_eq!(shell_command(&attributed).unwrap(), attributed);
        }
        for command in [
            "gh pr merge 7 --rebase",
            "gh pr merge --disable-auto",
            "gh pr create",
            "echo gh pr merge --merge",
        ] {
            assert_eq!(shell_command(command).unwrap(), command);
        }
        for command in [
            "gh pr merge --merge --body=keep",
            "gh pr merge -s -F body.txt",
            "gh pr merge -s && echo x",
        ] {
            assert!(shell_command(command).is_err());
        }
    }

    #[test]
    fn preserves_body_and_other_trailers_and_normalizes_duplicates() {
        let original = "fix: ünicode\r\n\r\nBody\r\n\r\nCo-authored-by: Ada <a@example.org>\r\nSigned-off-by: A <a@example.org>";
        let expected = format!("{}\n{COAUTHOR}", original.replace("\r\n", "\n"));
        assert_eq!(message(original), expected);
        assert_eq!(
            message(&format!("{expected}\n{}\n", COAUTHOR.to_lowercase())),
            expected
        );
        assert_eq!(message(&expected), expected);
        assert_eq!(message(""), COAUTHOR);
        assert_eq!(message("fix: one"), format!("fix: one\n\n{COAUTHOR}"));
    }
}
