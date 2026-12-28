use std::{
    fs,
    path::{Path, PathBuf},
};

use bh_router::AgentRole;

pub const MAX_FILES: usize = 32;
const MAX_BYTES: usize = 64 * 1024;
const MAX_PROMPT_CHARS: usize = 8000;
const MAX_DESCRIPTION_CHARS: usize = 240;
const MAX_TOOLS: usize = 24;
const MAX_NAME_CHARS: usize = 32;
const MAX_STEPS: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomAgent {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub tools: Option<Vec<String>>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base: AgentRole,
    pub steps: Option<usize>,
}

pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    name.len() <= MAX_NAME_CHARS
        && first.is_ascii_lowercase()
        && chars.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

fn parse_model(raw: &str) -> Result<(Option<String>, Option<String>), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok((None, None));
    }
    match raw.split_once('/') {
        Some((provider, model)) if !provider.is_empty() && !model.is_empty() => {
            Ok((Some(provider.to_owned()), Some(model.to_owned())))
        }
        Some(_) => Err("model must look like provider/model".to_owned()),
        None => Ok((None, Some(raw.to_owned()))),
    }
}

fn parse_tools(raw: &str) -> Result<Option<Vec<String>>, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "*" {
        return Ok(None);
    }
    let mut tools: Vec<String> = Vec::new();
    for part in raw
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if !part
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            return Err(format!("tool name {part:?} is not valid"));
        }
        if part != "none" && !tools.iter().any(|tool| tool == part) {
            tools.push(part.to_owned());
        }
        if tools.len() > MAX_TOOLS {
            return Err("too many tools".to_owned());
        }
    }
    Ok(Some(tools))
}

pub fn parse(text: &str) -> Result<Option<CustomAgent>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---") else {
        return Ok(None);
    };
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
        .ok_or("the frontmatter must start with a line break")?;
    let Some((head, body)) = rest.split_once("\n---") else {
        return Err("the frontmatter is not closed with ---".to_owned());
    };
    let body = body
        .strip_prefix("\r\n")
        .or_else(|| body.strip_prefix('\n'))
        .unwrap_or(body);
    let mut name = String::new();
    let mut description = String::new();
    let mut tools = Ok(None);
    let mut model_text = String::new();
    let mut role_text = String::new();
    let mut steps = None;
    for line in head.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(format!("frontmatter line is not key: value: {line:?}"));
        };
        let value = value.trim().trim_matches('"').to_owned();
        match key.trim() {
            "name" => name = value,
            "description" => description = value,
            "tools" => tools = parse_tools(&value),
            "model" => model_text = value,
            "role" => role_text = value,
            "steps" => {
                steps = Some(
                    value
                        .parse::<usize>()
                        .ok()
                        .filter(|steps| (1..=MAX_STEPS).contains(steps))
                        .ok_or_else(|| {
                            format!("steps must be a whole number from 1 to {MAX_STEPS}")
                        })?,
                );
            }
            other => return Err(format!("unknown frontmatter key {other:?}")),
        }
    }
    if !valid_name(&name) {
        return Err(
            "name must be lowercase letters, digits and dashes (at most 32 characters)".to_owned(),
        );
    }
    if description.is_empty() {
        return Err("description is required".to_owned());
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err("description is too long".to_owned());
    }
    let prompt = body.trim().to_owned();
    if prompt.is_empty() {
        return Err("the agent instructions are empty".to_owned());
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err("the agent instructions are too long".to_owned());
    }
    let base = if role_text.is_empty() {
        AgentRole::Implementer
    } else {
        AgentRole::parse(&role_text)
            .ok_or_else(|| format!("role {role_text:?} is not a built-in role"))?
    };
    let (provider, model) = parse_model(&model_text)?;
    Ok(Some(CustomAgent {
        name,
        description,
        prompt,
        tools: tools?,
        provider,
        model,
        base,
        steps,
    }))
}

pub fn render(agent: &CustomAgent) -> Result<String, String> {
    let mut text = format!(
        "---\nname: {}\ndescription: {}\nrole: {}\n",
        agent.name,
        agent.description,
        agent.base.name()
    );
    if let Some(tools) = &agent.tools {
        let list = if tools.is_empty() {
            "none".to_owned()
        } else {
            tools.join(", ")
        };
        text.push_str("tools: ");
        text.push_str(&list);
        text.push('\n');
    }
    if let Some(model) = &agent.model {
        text.push_str("model: ");
        if let Some(provider) = &agent.provider {
            text.push_str(provider);
            text.push('/');
        }
        text.push_str(model);
        text.push('\n');
    }
    if let Some(steps) = agent.steps {
        text.push_str("steps: ");
        text.push_str(&steps.to_string());
        text.push('\n');
    }
    text.push_str("---\n");
    text.push_str(agent.prompt.trim());
    text.push('\n');
    match parse(&text)? {
        Some(read) if read == *agent => Ok(text),
        _ => Err(
            "The agent cannot be saved because a field has text that would be read differently. Keep the description on one line without quotes at its ends."
                .to_owned(),
        ),
    }
}

pub fn locate(project: Option<&Path>, name: &str) -> Option<(PathBuf, CustomAgent)> {
    locate_with(project, global_folder().as_deref(), name)
}

fn locate_with(
    project: Option<&Path>,
    global: Option<&Path>,
    name: &str,
) -> Option<(PathBuf, CustomAgent)> {
    let folders = [project.map(project_folder), global.map(Path::to_path_buf)];
    folders.into_iter().flatten().find_map(|folder| {
        agent_files(&folder).into_iter().rev().find_map(|path| {
            let text = fs::read_to_string(&path).ok()?;
            let agent = parse(&text).ok()??;
            (agent.name == name).then_some((path, agent))
        })
    })
}

fn agent_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        })
        .collect();
    paths.sort();
    paths.truncate(MAX_FILES);
    paths
}

fn read_folder(folder: &Path, into: &mut Vec<CustomAgent>) {
    for path in agent_files(folder) {
        let Ok(bytes) = fs::read(&path) else {
            tracing::warn!(path = %path.display(), "a custom agent file could not be read");
            continue;
        };
        if bytes.len() > MAX_BYTES {
            tracing::warn!(path = %path.display(), "a custom agent file is larger than 64 KiB");
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            tracing::warn!(path = %path.display(), "a custom agent file is not UTF-8");
            continue;
        };
        match parse(&text) {
            Ok(Some(agent)) => {
                if let Some(existing) = into.iter_mut().find(|item| item.name == agent.name) {
                    *existing = agent;
                } else {
                    into.push(agent);
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "a custom agent file was skipped");
            }
        }
    }
}

pub fn global_folder() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join("BarryHarness").join("agents"))
}

pub fn project_folder(project: &Path) -> PathBuf {
    project.join(".barry").join("agents")
}

pub fn discover_with(project: Option<&Path>, global: Option<&Path>) -> Vec<CustomAgent> {
    let mut agents = Vec::new();
    if let Some(folder) = global {
        read_folder(folder, &mut agents);
    }
    if let Some(folder) = project {
        read_folder(&project_folder(folder), &mut agents);
    }
    agents.truncate(MAX_FILES);
    agents
}

pub fn discover(project: Option<&Path>) -> Vec<CustomAgent> {
    discover_with(project, global_folder().as_deref())
}

pub fn find(project: Option<&Path>, name: &str) -> Option<CustomAgent> {
    discover(project)
        .into_iter()
        .find(|agent| agent.name == name)
}

pub fn keeps_tool(agent: &CustomAgent, name: &str) -> bool {
    match &agent.tools {
        None => true,
        Some(list) => list.iter().any(|tool| tool == name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, file: &str, text: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(file), text).unwrap();
    }

    fn agent_text(name: &str, role: &str, tools: &str) -> String {
        format!(
            "---\nname: {name}\ndescription: Checks {name}\ntools: {tools}\nrole: {role}\n---\nYou are {name}. Be careful.\n"
        )
    }

    #[test]
    fn a_rendered_agent_reads_back_the_same() {
        let mut agent = CustomAgent {
            name: "checker".to_owned(),
            description: "Checks: things, twice".to_owned(),
            prompt: "Look closely.\n\n---\nThen report.".to_owned(),
            tools: Some(vec!["read_file".to_owned(), "grep".to_owned()]),
            provider: Some("openai".to_owned()),
            model: Some("vendor/model:free".to_owned()),
            base: AgentRole::Reviewer,
            steps: Some(9),
        };
        assert_eq!(parse(&render(&agent).unwrap()).unwrap().unwrap(), agent);
        agent.tools = None;
        agent.provider = None;
        agent.model = None;
        agent.steps = None;
        assert_eq!(parse(&render(&agent).unwrap()).unwrap().unwrap(), agent);
        agent.description = "two\nlines: here".to_owned();
        assert!(render(&agent).is_err());
    }

    #[test]
    fn a_step_limit_is_read_and_checked() {
        let text = |steps: &str| {
            format!("---\nname: quick\ndescription: Quick look\nsteps: {steps}\n---\nBe brief.\n")
        };
        assert_eq!(parse(&text("12")).unwrap().unwrap().steps, Some(12));
        for wrong in ["0", "1001", "many"] {
            assert!(parse(&text(wrong)).unwrap_err().contains("steps"));
        }
    }

    #[test]
    fn a_file_with_frontmatter_parses() {
        let parsed = parse(
            "\u{feff}---\r\nname: security-reviewer\r\ndescription: Reviews changes for security problems\r\ntools: read_file, grep, run_shell\r\nmodel: local/model-large\r\nrole: reviewer\r\n---\r\nReview the diff for secrets.\r\n",
        )
        .unwrap()
        .unwrap();
        assert_eq!(parsed.name, "security-reviewer");
        assert_eq!(parsed.description, "Reviews changes for security problems");
        assert_eq!(
            parsed.tools,
            Some(vec![
                "read_file".to_owned(),
                "grep".to_owned(),
                "run_shell".to_owned()
            ])
        );
        assert_eq!(parsed.provider.as_deref(), Some("local"));
        assert_eq!(parsed.model.as_deref(), Some("model-large"));
        assert_eq!(parsed.base, AgentRole::Reviewer);
        assert_eq!(parsed.prompt, "Review the diff for secrets.");
    }

    #[test]
    fn defaults_apply_when_optional_fields_are_missing() {
        let parsed = parse("---\nname: helper\ndescription: Helps\n---\nDo the task.\n")
            .unwrap()
            .unwrap();
        assert_eq!(parsed.tools, None);
        assert_eq!(parsed.base, AgentRole::Implementer);
        assert_eq!(parsed.provider, None);

        let star = parse(&agent_text("star", "tester", "*")).unwrap().unwrap();
        assert_eq!(star.tools, None);
        let none = parse(&agent_text("none-tools", "researcher", "none"))
            .unwrap()
            .unwrap();
        assert_eq!(none.tools, Some(Vec::new()));
    }

    #[test]
    fn plain_markdown_and_broken_files_are_handled() {
        assert_eq!(parse("# Just notes\n").unwrap(), None);
        assert!(parse("---\nname: Bad Name\ndescription: x\n---\nbody").is_err());
        assert!(
            parse("---\nname: ok\n---\nbody").is_err(),
            "description is required"
        );
        assert!(parse("---\nname: ok\ndescription: x\nextra: y\n---\nbody").is_err());
        assert!(parse("---\nname: ok\ndescription: x\nrole: boss\n---\nbody").is_err());
        assert!(parse("---\nname: ok\ndescription: x\nmodel: provider/\n---\nbody").is_err());
        assert!(parse("---\nname: ok\ndescription: x\ntools: read file\n---\nbody").is_err());
        assert!(
            parse("---\nname: ok\ndescription: x\n---\n  \n").is_err(),
            "empty prompt"
        );
        assert!(
            parse("---\nname: ok\ndescription: x\n").is_err(),
            "unclosed frontmatter"
        );
    }

    #[test]
    fn project_files_override_global_ones_and_bad_files_are_skipped() {
        let root = std::env::temp_dir().join(format!("bh-agents-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let global = root.join("global");
        let project = root.join("project");
        write(
            &global,
            "a.md",
            &agent_text("shared", "researcher", "read_file"),
        );
        write(&global, "b.md", &agent_text("only-global", "reviewer", "*"));
        write(
            &global,
            "bad.md",
            "---\nname: Bad Name\ndescription: x\n---\nbody",
        );
        write(&global, "notes.md", "# not an agent\n");
        write(
            &project.join(".barry").join("agents"),
            "a.md",
            &agent_text("shared", "tester", "grep"),
        );
        write(
            &project.join(".barry").join("agents"),
            "c.md",
            &agent_text("local", "architect", "*"),
        );

        let agents = discover_with(Some(&project), Some(&global));
        let names: Vec<&str> = agents.iter().map(|agent| agent.name.as_str()).collect();
        assert_eq!(names, vec!["shared", "only-global", "local"]);
        let shared = agents.iter().find(|agent| agent.name == "shared").unwrap();
        assert_eq!(shared.base, AgentRole::Tester);
        assert_eq!(shared.tools, Some(vec!["grep".to_owned()]));
        assert!(keeps_tool(shared, "grep"));
        assert!(!keeps_tool(shared, "read_file"));
        let only_global = agents
            .iter()
            .find(|agent| agent.name == "only-global")
            .unwrap();
        assert!(keeps_tool(only_global, "anything"));
        fs::remove_dir_all(root).ok();
    }
}
