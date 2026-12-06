use std::path::{Path, PathBuf};

use serde::Serialize;

const MAX_COMMANDS: usize = 200;
const MAX_TEMPLATE: usize = 40_000;
const MAX_DEPTH: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub source: String,
    pub action: bool,
}

const ACTIONS: [(&str, &str); 3] = [
    (
        "rewind",
        "Go back to an earlier message and undo its file changes",
    ),
    ("fork", "Continue from here in a new conversation"),
    ("export", "Save this conversation as a Markdown file"),
];

const BUILT_IN: [(&str, &str); 2] = [
    ("review", "Review uncommitted changes, a commit or a branch"),
    (
        "init",
        "Create or update the AGENTS.md instructions for this project",
    ),
];

fn global_directory() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("BarryHarness").join("commands")
}

fn project_directory(project: &Path) -> PathBuf {
    project.join(".barry").join("commands")
}

fn split_front_matter(text: &str) -> (String, &str) {
    let text = text.trim_start_matches('\u{feff}');
    let Some(rest) = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
    else {
        return (String::new(), text);
    };
    let Some(end) = rest.find("\n---") else {
        return (String::new(), text);
    };
    let head = &rest[..end];
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']);
    let description = head
        .lines()
        .find_map(|line| line.trim().strip_prefix("description:"))
        .map_or_default(|value| value.trim().trim_matches(['"', '\'']).to_owned());
    (description, body)
}

fn collect(directory: &Path, source: &str, found: &mut Vec<(SlashCommand, String)>) {
    walk(directory, directory, source, 0, found);
}

fn walk(
    base: &Path,
    directory: &Path,
    source: &str,
    depth: usize,
    found: &mut Vec<(SlashCommand, String)>,
) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    paths.sort();
    for path in paths {
        if found.len() >= MAX_COMMANDS {
            return;
        }
        if path.is_dir() {
            if depth < MAX_DEPTH {
                walk(base, &path, source, depth + 1, found);
            }
            continue;
        }
        if path.extension().and_then(|value| value.to_str()) != Some("md") {
            continue;
        }
        let Ok(relative) = path.strip_prefix(base) else {
            continue;
        };
        let name = relative
            .with_extension("")
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":");
        if !valid_name(&name) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (description, body) = split_front_matter(&text);
        let body: String = body.chars().take(MAX_TEMPLATE).collect();
        if body.trim().is_empty() {
            continue;
        }
        let description = if description.is_empty() {
            body.lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(80)
                .collect()
        } else {
            description
        };
        found.push((
            SlashCommand {
                name,
                description,
                source: source.to_owned(),
                action: false,
            },
            body,
        ));
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 60
        && name
            .chars()
            .all(|symbol| symbol.is_alphanumeric() || matches!(symbol, '-' | '_' | ':' | '.'))
}

fn custom(project: Option<&Path>) -> Vec<(SlashCommand, String)> {
    let mut all = Vec::new();
    if let Some(project) = project {
        collect(&project_directory(project), "project", &mut all);
    }
    collect(&global_directory(), "global", &mut all);
    let mut unique: Vec<(SlashCommand, String)> = Vec::new();
    for entry in all {
        if unique.iter().all(|known| known.0.name != entry.0.name) {
            unique.push(entry);
        }
    }
    unique
}

#[tauri::command(async)]
#[allow(clippy::needless_pass_by_value)]
pub fn slash_list(
    state: tauri::State<'_, crate::commands::AppState>,
    session: String,
) -> Vec<SlashCommand> {
    let context = crate::commands::project_context(&state, &session);
    list(context.root().as_deref())
}

pub fn list(project: Option<&Path>) -> Vec<SlashCommand> {
    let mut commands: Vec<SlashCommand> = custom(project)
        .into_iter()
        .map(|(command, _)| command)
        .collect();
    for (name, description) in BUILT_IN {
        if commands.iter().all(|known| known.name != name) {
            commands.push(SlashCommand {
                name: name.to_owned(),
                description: description.to_owned(),
                source: "built-in".to_owned(),
                action: false,
            });
        }
    }
    for (name, description) in ACTIONS {
        commands.push(SlashCommand {
            name: name.to_owned(),
            description: description.to_owned(),
            source: "built-in".to_owned(),
            action: true,
        });
    }
    commands
}

pub fn split(prompt: &str) -> Option<(&str, &str)> {
    let rest = prompt.trim().strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, arguments) = rest.split_at(end);
    valid_name(name).then(|| (name, arguments.trim()))
}

fn positional(arguments: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for symbol in arguments.chars() {
        match quote {
            Some(mark) if symbol == mark => quote = None,
            None if symbol == '"' || symbol == '\'' => {
                quote = Some(symbol);
                started = true;
            }
            None if symbol.is_whitespace() => {
                if started || !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            _ => current.push(symbol),
        }
    }
    if started || !current.is_empty() {
        parts.push(current);
    }
    parts
}

pub fn render(template: &str, arguments: &str) -> String {
    let parts = positional(arguments);
    let mut used = template.contains("$ARGUMENTS");
    let mut text = template.replace("$ARGUMENTS", arguments);
    for index in (1..=9).rev() {
        let token = format!("${index}");
        if text.contains(&token) {
            used = true;
            text = text.replace(&token, parts.get(index - 1).map_or("", String::as_str));
        }
    }
    if !used && !arguments.is_empty() {
        text.push_str("\n\n");
        text.push_str(arguments);
    }
    text
}

fn review_prompt(arguments: &str) -> String {
    let mut words = arguments.split_whitespace();
    let (target, extra) = match words.next() {
        Some("commit") => match words.next() {
            Some(commit) => (
                format!(
                    "the commit {commit}. Use git_log to find it and git_diff to read its changes"
                ),
                words.collect::<Vec<_>>().join(" "),
            ),
            None => ("the latest commit".to_owned(), String::new()),
        },
        Some("branch") => match words.next() {
            Some(base) => (
                format!(
                    "everything this branch changed compared with {base}. Use git_diff against {base}"
                ),
                words.collect::<Vec<_>>().join(" "),
            ),
            None => ("this branch compared with main".to_owned(), String::new()),
        },
        _ => (
            "the uncommitted changes in the working tree".to_owned(),
            arguments.to_owned(),
        ),
    };
    let mut prompt = format!(
        "Review {target}. Use git_status and git_diff to see what changed, and read the surrounding code where a change needs context. Do not modify any files.\n\nReport findings first, ordered by severity: bugs, security problems, broken edge cases and missing tests. Give each finding the file and line and a concrete fix. If you find nothing wrong, say so in one line."
    );
    if !extra.is_empty() {
        prompt.push_str("\n\nFocus on: ");
        prompt.push_str(&extra);
    }
    prompt
}

const INIT_PROMPT: &str = "Look through this project and create an AGENTS.md file in its root, or improve the one that exists. Cover what a new contributor needs: what the project is, how to build, run and test it, the folder layout, the coding conventions you can see in the code, and anything surprising. Keep it short and factual, and only write what you verified by reading the project.";

pub fn expand(prompt: &str, project: Option<&Path>) -> Option<String> {
    let (name, arguments) = split(prompt)?;
    if let Some((_, template)) = custom(project)
        .into_iter()
        .find(|(command, _)| command.name == name)
    {
        return Some(render(&template, arguments));
    }
    match name {
        "review" => Some(review_prompt(arguments)),
        "init" => Some(if arguments.is_empty() {
            INIT_PROMPT.to_owned()
        } else {
            format!("{INIT_PROMPT}\n\n{arguments}")
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{expand, list, positional, render, review_prompt, split, split_front_matter};

    fn scratch(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("bh-slash-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_slash_prompt_is_split_into_name_and_arguments() {
        assert_eq!(split("/review src/a.rs"), Some(("review", "src/a.rs")));
        assert_eq!(split("  /init  "), Some(("init", "")));
        assert_eq!(split("/team:review x"), Some(("team:review", "x")));
        assert_eq!(split("review"), None);
        assert_eq!(split("/ nothing"), None);
        assert_eq!(split("/a/b"), None);
    }

    #[test]
    fn arguments_fill_all_and_positional_placeholders() {
        assert_eq!(render("Check $ARGUMENTS now", "a b"), "Check a b now");
        assert_eq!(
            render("Check $1. Focus on $2.", "src/a.rs \"error handling\""),
            "Check src/a.rs. Focus on error handling."
        );
        assert_eq!(render("Hello", ""), "Hello");
        assert_eq!(render("Hello", "world"), "Hello\n\nworld");
        assert_eq!(render("$1 and $2", "one"), "one and ");
        assert_eq!(positional("a 'b c' \"\" d"), vec!["a", "b c", "", "d"]);
    }

    #[test]
    fn front_matter_gives_the_description_and_the_body() {
        let (description, body) =
            split_front_matter("---\ndescription: \"Audit a file\"\n---\nAudit $1.");
        assert_eq!(description, "Audit a file");
        assert_eq!(body, "Audit $1.");
        let (description, body) = split_front_matter("No front matter here");
        assert_eq!(description, "");
        assert_eq!(body, "No front matter here");
    }

    #[test]
    fn project_commands_load_from_nested_folders_and_expand() {
        let project = scratch("project");
        let directory = project.join(".barry").join("commands");
        std::fs::create_dir_all(directory.join("team")).unwrap();
        std::fs::write(
            directory.join("audit.md"),
            "---\ndescription: Audit one file\n---\nAudit $1 for bugs.",
        )
        .unwrap();
        std::fs::write(
            directory.join("team").join("ship.md"),
            "Prepare a release of $ARGUMENTS",
        )
        .unwrap();
        std::fs::write(directory.join("notes.txt"), "ignored").unwrap();
        let names: Vec<String> = list(Some(&project))
            .into_iter()
            .map(|command| command.name)
            .collect();
        assert!(names.contains(&"audit".to_owned()), "{names:?}");
        assert!(names.contains(&"team:ship".to_owned()), "{names:?}");
        assert!(!names.contains(&"notes".to_owned()));
        assert_eq!(
            expand("/audit src/lib.rs", Some(&project)).as_deref(),
            Some("Audit src/lib.rs for bugs.")
        );
        assert_eq!(
            expand("/team:ship v2", Some(&project)).as_deref(),
            Some("Prepare a release of v2")
        );
        assert_eq!(expand("/unknown", Some(&project)), None);
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn built_in_commands_and_actions_are_listed() {
        let commands = list(None);
        assert!(
            commands
                .iter()
                .any(|command| command.name == "review" && !command.action)
        );
        assert!(
            commands
                .iter()
                .any(|command| command.name == "rewind" && command.action)
        );
    }

    #[test]
    fn review_targets_the_working_tree_a_commit_or_a_branch() {
        assert!(review_prompt("").contains("uncommitted changes"));
        let commit = review_prompt("commit abc123 security");
        assert!(commit.contains("abc123") && commit.contains("Focus on: security"));
        assert!(review_prompt("branch develop").contains("compared with develop"));
        assert!(review_prompt("auth only").contains("Focus on: auth only"));
        assert!(review_prompt("").contains("Do not modify any files"));
    }
}
