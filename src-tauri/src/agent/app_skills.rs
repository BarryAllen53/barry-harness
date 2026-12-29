use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use bh_ext::{
    models,
    skills::{self, Skill, Source},
};
use bh_types::ToolSpec;
use serde_json::{Value, json};

use super::{
    Agent,
    app_config::{Plan, required, text},
    app_history::{
        Draft, FileEdit, current, global, holds, plan_files, plan_removal, relative, scope_base,
        wanted_file,
    },
    excerpt, spec,
};

pub(super) const NAMES: [&str; 8] = [
    "skill_inspect",
    "skill_save",
    "skill_remove",
    "instructions_read",
    "instructions_save",
    "command_list",
    "command_save",
    "command_remove",
];
const MAX_LISTED_FILES: usize = 200;
const MAX_READ_CHARS: usize = 60_000;
const MAX_LISTED_CHARS: usize = 4_000;

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "skill_inspect",
            "Look inside an installed skill: its folder, its files and the versions written for certain models. Give model to see which version that model gets, or file to read one file.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1},"file":{"type":"string","description":"Path inside the skill folder, for example models/deepseek-4.1.md."},"model":{"type":"string","description":"provider/model. Defaults to the model in use."}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "skill_save",
            "Create a skill or change an installed one, in this project or for every project. Use models to write a version for a model: Barry then uses that version on its own whenever that model runs, and SKILL.md for every other model. Several models and files fit in one call. Omitted fields stay as they are. Changing a skill of a plugin saves a full copy that is used instead. The user sees every line first. To install an existing skill from a git address or folder, use plugin_install first.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1},"scope":{"type":"string","enum":["global","project"],"description":"Where a new skill is saved. Defaults to global, for every project."},"description":{"type":"string","description":"One line saying when to use it. Required for a new skill."},"instructions":{"type":"string","description":"The whole text of SKILL.md below its header. Required for a new skill."},"models":{"type":"object","additionalProperties":{"type":"string"},"description":"Model name to instructions, for example {\"deepseek-4.1\":\"...\",\"claude-opus\":\"...\"}. A family name such as deepseek covers all its models and the most exact name wins. The text replaces SKILL.md for that model; start it with a header holding mode: add to add to SKILL.md instead. An empty text removes the version."},"files":{"type":"object","additionalProperties":{"type":"string"},"description":"Other text files as path to text, for example {\"references/api.md\":\"...\"}. An empty text removes the file."}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "skill_remove",
            "Remove a skill of this project or of every project. Its folder is kept in a removed folder. A skill of a plugin goes away with plugin_remove.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "instructions_read",
            "Read the standing instructions Barry adds to every conversation: the AGENTS.md of this project and of every project, and the rules that only apply to certain models. Give scope, and model for the rules of one model, to read one file in full.",
            r#"{"type":"object","properties":{"scope":{"type":"string","enum":["global","project"]},"model":{"type":"string"}},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "instructions_save",
            "Change the standing instructions Barry follows in this project or in every project. Give model to write rules that only apply while that model or model family is in use. The user sees the change first. It applies from the next message.",
            r#"{"type":"object","properties":{"scope":{"type":"string","enum":["global","project"],"description":"Defaults to global, for every project."},"model":{"type":"string","description":"Model name such as deepseek-4.1, or a family such as claude. Leave out for every model."},"mode":{"type":"string","enum":["append","replace","remove"],"description":"Defaults to append."},"text":{"type":"string","description":"Required unless mode is remove."}},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "command_list",
            "List the slash commands of the message box, or read one custom command by name.",
            r#"{"type":"object","properties":{"name":{"type":"string"}},"required":[],"additionalProperties":false}"#,
        ),
        spec(
            "command_save",
            "Create or change a custom slash command, a prompt the user runs by typing its name after a slash. In the prompt, $ARGUMENTS stands for everything typed after the command and $1 to $9 for single words. The user sees it first.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1,"description":"For example ship, or team:ship."},"scope":{"type":"string","enum":["global","project"],"description":"Where a new command is saved. Defaults to global, for every project."},"description":{"type":"string"},"prompt":{"type":"string","description":"Required for a new command."}},"required":["name"],"additionalProperties":false}"#,
        ),
        spec(
            "command_remove",
            "Remove a custom slash command. Its file is kept in a removed folder.",
            r#"{"type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"],"additionalProperties":false}"#,
        ),
    ]
}

pub(super) fn plan(agent: &Agent<'_>, name: &str, args: &Value) -> Result<Plan, String> {
    match name {
        "skill_inspect" => inspect(agent, args),
        "skill_save" => save_skill(agent, args),
        "skill_remove" => remove_skill(agent, args),
        "instructions_read" => read_instructions(agent, args),
        "instructions_save" => save_instructions(agent, args),
        "command_list" => list_commands(agent, args),
        "command_save" => save_command(agent, args),
        "command_remove" => remove_command(agent, args),
        _ => Err("Unknown operation.".to_owned()),
    }
}

fn model_in_use(agent: &Agent<'_>) -> Option<String> {
    agent.run.and_then(crate::run_context::RunContext::model)
}

fn find_skill(agent: &Agent<'_>, name: &str) -> Result<Option<Skill>, String> {
    let extensions = agent
        .extensions
        .ok_or("The extension list is unavailable.")?;
    Ok(extensions.discover(agent.project).skill(name).cloned())
}

fn skill_name(args: &Value) -> Result<String, String> {
    skills::normalize_name(&required(args, "name")?)
        .ok_or_else(|| "The name needs letters or digits, at most 64.".to_owned())
}

fn installed(agent: &Agent<'_>, args: &Value) -> Result<Skill, String> {
    let name = skill_name(args)?;
    find_skill(agent, &name)?.ok_or_else(|| format!("There is no skill named {name}."))
}

fn model_file(model: &str) -> Result<String, String> {
    models::file_name(model).ok_or_else(|| {
        format!("{model} is not a usable model name. Write it like deepseek-4.1 or claude.")
    })
}

fn listed(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = VecDeque::from([folder.to_path_buf()]);
    while let Some(next) = pending.pop_front() {
        for entry in std::fs::read_dir(next)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
        {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push_back(entry.path());
            } else if kind.is_file()
                && files.len() < MAX_LISTED_FILES
                && let Ok(path) = entry.path().strip_prefix(folder)
            {
                files.push(path.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort();
    files
}

fn inspect(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let skill = installed(agent, args)?;
    let title = format!("Look at the skill {}", skill.name);
    if skill.source == Source::Builtin {
        return Ok(Plan::report(
            &title,
            format!(
                "{} is part of Barry and has no files to change. Read it with the skill tool.",
                skill.name
            ),
        ));
    }
    if let Some(file) = text(args, "file") {
        let path = match skill.folder() {
            Some(folder) => {
                let path = folder.join(relative(&file)?);
                if !holds(folder, &path) {
                    return Err(format!("{file} is outside the skill folder."));
                }
                path
            }
            None if file.eq_ignore_ascii_case("SKILL.md") => skill.path,
            None => return Err("This skill is a single file.".to_owned()),
        };
        let body = current(&path)?.ok_or_else(|| format!("There is no file {file}."))?;
        return Ok(Plan::report(&title, excerpt(&body, MAX_READ_CHARS)));
    }
    let model = text(args, "model").or_else(|| model_in_use(agent));
    let used = model.as_ref().map(|model| {
        skill
            .model_folder()
            .and_then(|folder| models::best(&folder, model))
            .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
            .map_or_else(
                || "SKILL.md".to_owned(),
                |name| format!("{}/{name}", models::FOLDER),
            )
    });
    let source = match &skill.source {
        Source::Plugin(name) => format!("plugin {name}"),
        Source::Project => "this project".to_owned(),
        Source::Global | Source::Builtin => "every project".to_owned(),
    };
    Ok(Plan::report(
        &title,
        json!({
            "name": skill.name,
            "description": skill.description,
            "from": source,
            "path": skill.path,
            "files": skill.folder().map(listed),
            "model": model,
            "file_for_model": used,
        })
        .to_string(),
    ))
}

fn quoted(value: &str) -> String {
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("\"{}\"", line.replace(['"', '\\'], "'"))
}

fn composed(
    old: Option<&str>,
    name: Option<&str>,
    description: Option<&str>,
    body: Option<&str>,
) -> String {
    let Some(old) = old else {
        let name = name.map_or_else(String::new, |name| format!("name: {name}\n"));
        let description = description.map_or_else(String::new, |value| {
            format!("description: {}\n", quoted(value))
        });
        return format!(
            "---\n{name}{description}---\n\n{}\n",
            body.unwrap_or_default().trim()
        );
    };
    if description.is_none() && body.is_none() {
        return old.to_owned();
    }
    let windows = old.contains("\r\n");
    let unified = old.replace("\r\n", "\n");
    let (header, rest) = skills::split_front_matter(&unified);
    let mut lines: Vec<String> = Vec::new();
    let mut skipping = false;
    for line in header.unwrap_or_default().lines() {
        let nested = line.trim().is_empty() || line.starts_with([' ', '\t']);
        skipping = description.is_some()
            && (skipping && nested || !nested && line.trim_start().starts_with("description:"));
        if !skipping {
            lines.push(line.to_owned());
        }
    }
    if let Some(value) = description {
        lines.push(format!("description: {}", quoted(value)));
    }
    let rest = body.map_or_else(|| rest.to_owned(), |body| format!("\n{}\n", body.trim()));
    let text = if lines.is_empty() {
        rest.trim_start().to_owned()
    } else {
        format!("---\n{}\n---\n{rest}", lines.join("\n"))
    };
    if windows {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

struct Target {
    folder: PathBuf,
    main: PathBuf,
    old: Option<String>,
    source: Option<PathBuf>,
    replaced: Option<PathBuf>,
    note: Option<String>,
}

fn target(agent: &Agent<'_>, args: &Value, name: &str, extra: bool) -> Result<Target, String> {
    let (base, project) = scope_base(agent, args)?;
    let root = if project {
        base.join(".barry").join("skills")
    } else {
        base.join("skills")
    };
    let folder = root.join(name);
    let Some(skill) = find_skill(agent, name)? else {
        return Ok(Target {
            main: folder.join("SKILL.md"),
            folder,
            old: None,
            source: None,
            replaced: None,
            note: None,
        });
    };
    let scoped = text(args, "scope").is_some();
    let stays = match &skill.source {
        Source::Builtin => {
            return Err(format!(
                "{name} is part of Barry and cannot be changed. Save it under another name."
            ));
        }
        Source::Plugin(_) => false,
        Source::Project => !scoped || project,
        Source::Global => !scoped || !project,
    };
    let old = current(&skill.path)?;
    if !stays {
        return Ok(Target {
            note: Some(format!(
                "This saves a copy of the whole installed skill in {}. {} Later updates of the original do not reach the copy.",
                folder.display(),
                if skill.source == Source::Project {
                    "This project keeps using its own version."
                } else {
                    "The copy is used from now on."
                }
            )),
            main: folder.join("SKILL.md"),
            folder,
            old,
            source: skill.folder().map(Path::to_path_buf),
            replaced: None,
        });
    }
    if let Some(folder) = skill.folder() {
        return Ok(Target {
            folder: folder.to_path_buf(),
            main: skill.path.clone(),
            old,
            source: None,
            replaced: None,
            note: None,
        });
    }
    let folder = skill.path.with_file_name(name);
    Ok(if extra {
        Target {
            main: folder.join("SKILL.md"),
            folder,
            old,
            source: None,
            replaced: Some(skill.path),
            note: Some("The skill was a single file and becomes a folder.".to_owned()),
        }
    } else {
        Target {
            main: skill.path,
            folder,
            old,
            source: None,
            replaced: None,
            note: None,
        }
    })
}

type NamedTexts = Vec<(PathBuf, Option<String>)>;

fn extra_files(args: &Value) -> Result<(NamedTexts, Vec<String>), String> {
    let mut extra = NamedTexts::new();
    let mut tuned = Vec::new();
    for (model, body) in wanted_file(args, "models")? {
        let file = model_file(&model)?;
        if body.is_some() {
            tuned.push(file.trim_end_matches(".md").to_owned());
        }
        extra.push((Path::new(models::FOLDER).join(file), body));
    }
    for (file, body) in wanted_file(args, "files")? {
        let path = relative(&file)?;
        if path
            .to_string_lossy()
            .to_lowercase()
            .trim_end_matches(".tmp")
            == "skill.md"
        {
            return Err("Change SKILL.md with description and instructions.".to_owned());
        }
        extra.push((path, body));
    }
    let mut seen = std::collections::HashSet::new();
    if let Some((path, _)) = extra
        .iter()
        .find(|(path, _)| !seen.insert(path.to_string_lossy().to_lowercase()))
    {
        return Err(format!("{} is given twice.", path.display()));
    }
    Ok((extra, tuned))
}

fn save_skill(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let name = skill_name(args)?;
    let (extra, tuned) = extra_files(args)?;
    let target = target(agent, args, &name, !extra.is_empty())?;
    let description = text(args, "description");
    let body = text(args, "instructions");
    let new = target.old.is_none();
    if new && (description.is_none() || body.is_none()) {
        return Err(format!(
            "There is no skill named {name}. Give description and instructions to create it."
        ));
    }
    let main = composed(
        target.old.as_deref(),
        Some(&name),
        description.as_deref(),
        body.as_deref(),
    );
    let fresh = target.folder.symlink_metadata().is_err();
    if !fresh && (target.source.is_some() || new) {
        return Err(format!(
            "{} already exists. Pick another name or scope.",
            target.folder.display()
        ));
    }
    let before = |path: &Path| -> Result<Option<String>, String> {
        match &target.source {
            Some(source) => current(&source.join(path)),
            None => current(&target.folder.join(path)),
        }
    };
    let mut edits = vec![FileEdit {
        before: if target.source.is_some() {
            target.old.clone()
        } else {
            current(&target.main)?
        },
        path: target.main.clone(),
        after: Some(main),
    }];
    for (path, after) in extra {
        edits.push(FileEdit {
            before: before(&path)?,
            path: target.folder.join(path),
            after,
        });
    }
    if let Some(path) = target.replaced {
        edits.push(FileEdit {
            before: target.old.clone(),
            path,
            after: None,
        });
    }
    let versions = if tuned.is_empty() {
        String::new()
    } else {
        format!(
            " These models now get their own version automatically: {}.",
            tuned.join(", ")
        )
    };
    let created = (new || target.source.is_some()).then(|| target.folder.clone());
    plan_files(
        agent,
        Draft {
            title: format!("{} the skill {name}", if new { "Create" } else { "Change" }),
            note: target.note,
            summary: format!(
                "Saved the skill {name} in {}.{versions} It can be used right away.",
                target.folder.display()
            ),
            edits,
            source: target.source,
            created,
        },
    )
}

fn shelf(agent: &Agent<'_>, path: &Path) -> Result<PathBuf, String> {
    Ok(match agent.project.filter(|project| holds(project, path)) {
        Some(project) => project.join(".barry").join("removed"),
        None => global(agent)?.join("removed"),
    })
}

fn remove_skill(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let skill = installed(agent, args)?;
    match &skill.source {
        Source::Builtin => return Err(format!("{} is part of Barry.", skill.name)),
        Source::Plugin(plugin) => {
            return Err(format!(
                "{} belongs to the plugin {plugin}. Remove the plugin with plugin_remove.",
                skill.name
            ));
        }
        Source::Global | Source::Project => {}
    }
    let path = skill
        .folder()
        .map_or_else(|| skill.path.clone(), Path::to_path_buf);
    let folder = shelf(agent, &path)?.join("skills");
    plan_removal(agent, path, &folder, &format!("skill {}", skill.name))
}

fn rules_folder(base: &Path, project: bool) -> PathBuf {
    if project {
        base.join(".barry").join(models::FOLDER)
    } else {
        base.join(models::FOLDER)
    }
}

fn instructions_path(agent: &Agent<'_>, args: &Value) -> Result<PathBuf, String> {
    let (base, project) = scope_base(agent, args)?;
    match text(args, "model") {
        Some(model) => Ok(rules_folder(&base, project).join(model_file(&model)?)),
        None => Ok(base.join("AGENTS.md")),
    }
}

fn read_instructions(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let title = "Read the standing instructions";
    if text(args, "scope")
        .or_else(|| text(args, "model"))
        .is_some()
    {
        let path = instructions_path(agent, args)?;
        let body = current(&path)?.unwrap_or_else(|| "There is no such file yet.".to_owned());
        return Ok(Plan::report(
            title,
            format!("{}\n\n{}", path.display(), excerpt(&body, MAX_READ_CHARS)),
        ));
    }
    let model = model_in_use(agent).unwrap_or_default();
    let mut rows = Vec::new();
    let mut bases = vec![(global(agent)?, false)];
    bases.extend(agent.project.map(|project| (project.to_path_buf(), true)));
    for (base, project) in bases {
        let scope = if project { "project" } else { "global" };
        if let Some(body) = current(&base.join("AGENTS.md"))? {
            rows.push(json!({"scope": scope, "file": "AGENTS.md", "in_use": true, "text": excerpt(&body, MAX_LISTED_CHARS)}));
        }
        let folder = rules_folder(&base, project);
        let used = models::best(&folder, &model);
        for path in models::files(&folder) {
            let body = current(&path)?.unwrap_or_default();
            rows.push(json!({
                "scope": scope,
                "model": path.file_stem().map(|name| name.to_string_lossy().into_owned()),
                "in_use": used.as_ref() == Some(&path),
                "text": excerpt(&body, MAX_LISTED_CHARS),
            }));
        }
    }
    Ok(Plan::report(
        title,
        json!({"model": model, "instructions": rows}).to_string(),
    ))
}

fn save_instructions(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let path = instructions_path(agent, args)?;
    let before = current(&path)?;
    let mode = text(args, "mode").unwrap_or_else(|| "append".to_owned());
    let after = if mode == "remove" {
        if before.is_none() {
            return Err(format!("{} does not exist.", path.display()));
        }
        None
    } else {
        let wanted = required(args, "text")?;
        match before.as_deref().map(str::trim_end) {
            Some(old) if mode == "append" && !old.is_empty() => {
                Some(format!("{old}\n\n{wanted}\n"))
            }
            _ => Some(format!("{wanted}\n")),
        }
    };
    let whom = text(args, "model").map_or_else(
        || "every model".to_owned(),
        |model| format!("models matching {model}"),
    );
    let place = if text(args, "scope").as_deref() == Some("project") {
        "this project"
    } else {
        "every project"
    };
    let long = after
        .as_ref()
        .is_some_and(|text| text.chars().count() > bh_ext::agents::MAX_FILE_CHARS);
    plan_files(
        agent,
        Draft {
            title: format!("Change the instructions for {place}"),
            note: Some(format!("These rules apply to {whom} in {place}.")),
            summary: format!(
                "Saved the instructions for {whom} in {place}. They apply from the next message.{}",
                if long {
                    " The file is longer than Barry reads, so its end is ignored. Shorten it."
                } else {
                    ""
                }
            ),
            edits: vec![FileEdit {
                path,
                before,
                after,
            }],
            source: None,
            created: None,
        },
    )
}

fn command_path(folder: &Path, name: &str) -> Result<PathBuf, String> {
    if !crate::slash::valid_name(name) {
        return Err(format!(
            "{name} is not a usable command name. Use letters, digits, dashes and : for a group."
        ));
    }
    relative(&format!("{}.md", name.replace(':', "/"))).map(|path| folder.join(path))
}

fn command_name(args: &Value) -> Result<String, String> {
    Ok(required(args, "name")?.trim_start_matches('/').to_owned())
}

fn find_command(agent: &Agent<'_>, name: &str) -> Result<Option<PathBuf>, String> {
    let folders = agent
        .project
        .map(|project| project.join(".barry").join("commands"))
        .into_iter()
        .chain([global(agent)?.join("commands")]);
    for folder in folders {
        let path = command_path(&folder, name)?;
        if path.is_file() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn list_commands(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let title = "List slash commands";
    if text(args, "name").is_some() {
        let name = command_name(args)?;
        let path = find_command(agent, &name)?
            .ok_or_else(|| format!("There is no custom command named {name}."))?;
        let body = current(&path)?.unwrap_or_default();
        return Ok(Plan::report(
            title,
            format!("{}\n\n{}", path.display(), excerpt(&body, MAX_READ_CHARS)),
        ));
    }
    serde_json::to_string(&crate::slash::list(agent.project))
        .map(|text| Plan::report(title, text))
        .map_err(|error| error.to_string())
}

fn save_command(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let name = command_name(args)?;
    if bh_types::ipc::SLASH_ACTIONS
        .iter()
        .any(|(known, _)| *known == name)
    {
        return Err(format!("/{name} is built in. Pick another name."));
    }
    let existing = if text(args, "scope").is_none() {
        find_command(agent, &name)?
    } else {
        None
    };
    let path = if let Some(path) = existing {
        path
    } else {
        let (base, project) = scope_base(agent, args)?;
        let folder = if project {
            base.join(".barry").join("commands")
        } else {
            base.join("commands")
        };
        command_path(&folder, &name)?
    };
    let before = current(&path)?;
    let prompt = text(args, "prompt");
    if before.is_none() && prompt.is_none() {
        return Err("Give prompt for a new command.".to_owned());
    }
    let after = composed(
        before.as_deref(),
        None,
        text(args, "description").as_deref(),
        prompt.as_deref(),
    );
    plan_files(
        agent,
        Draft {
            title: format!(
                "{} the command /{name}",
                if before.is_some() { "Change" } else { "Create" }
            ),
            note: None,
            summary: format!("Saved /{name}. The user can type it in the message box now."),
            edits: vec![FileEdit {
                path,
                before,
                after: Some(after),
            }],
            source: None,
            created: None,
        },
    )
}

fn remove_command(agent: &Agent<'_>, args: &Value) -> Result<Plan, String> {
    let name = command_name(args)?;
    let path = find_command(agent, &name)?
        .ok_or_else(|| format!("There is no custom command named {name}."))?;
    let folder = shelf(agent, &path)?.join("commands");
    plan_removal(agent, path, &folder, &format!("command /{name}"))
}
