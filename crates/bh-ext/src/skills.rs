use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::plugins::Plugin;

pub const MAX_SKILLS: usize = 200;
pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_DESCRIPTION_CHARS: usize = 500;
pub const MAX_BODY_BYTES: u64 = 200 * 1024;

pub const COMPUTER_USE: &str = "computer-use";
pub const COMPUTER_USE_DESCRIPTION: &str = "Windows desktop control: screenshot to click coordinate mapping, real SendInput clicks, foreground checks, UI Automation limits and Chrome CDP.";
const COMPUTER_USE_BODY: &str = include_str!("../assets/computer-use.md");

pub const HARNESS_GUIDE: &str = "barry-harness";
pub const HARNESS_GUIDE_DESCRIPTION: &str = "How Barry itself works: where skills, plugins, MCP servers, AGENTS.md, project memory and project checks live and their exact file formats. Read it before you create or edit a skill, plugin, MCP server, AGENTS.md, memory or checks.json, and when asked how Barry works.";
const HARNESS_GUIDE_BODY: &str = include_str!("../assets/barry-harness.md");

pub fn computer_use_body() -> &'static str {
    COMPUTER_USE_BODY
}

pub fn builtin_body(name: &str) -> Option<&'static str> {
    match name {
        COMPUTER_USE => Some(COMPUTER_USE_BODY),
        HARNESS_GUIDE => Some(HARNESS_GUIDE_BODY),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Global,
    Project,
    Plugin(String),
    Builtin,
}

#[derive(Clone, Debug)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub source: Source,
}

pub fn discover(global: &Path, project: Option<&Path>, plugins: &[Plugin]) -> Vec<Skill> {
    let mut skills: Vec<Skill> = vec![
        Skill {
            name: COMPUTER_USE.to_owned(),
            description: COMPUTER_USE_DESCRIPTION.to_owned(),
            path: PathBuf::new(),
            source: Source::Builtin,
        },
        Skill {
            name: HARNESS_GUIDE.to_owned(),
            description: HARNESS_GUIDE_DESCRIPTION.to_owned(),
            path: PathBuf::new(),
            source: Source::Builtin,
        },
    ];
    for (directory, source) in roots(global, project, plugins) {
        collect(&directory, &source, &mut skills);
        if skills.len() >= MAX_SKILLS {
            break;
        }
    }
    skills.truncate(MAX_SKILLS);
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    skills
}

fn roots(global: &Path, project: Option<&Path>, plugins: &[Plugin]) -> Vec<(PathBuf, Source)> {
    let mut roots = Vec::new();
    if let Some(project) = project {
        roots.push((project.join(".barry").join("skills"), Source::Project));
        roots.push((project.join("skills"), Source::Project));
    }
    roots.push((global.join("skills"), Source::Global));
    for plugin in plugins.iter().filter(|plugin| plugin.problem.is_none()) {
        for directory in &plugin.skills {
            roots.push((directory.clone(), Source::Plugin(plugin.name.clone())));
        }
    }
    roots
}

impl Skill {
    pub fn folder(&self) -> Option<&Path> {
        self.path
            .file_name()
            .filter(|name| *name == "SKILL.md")
            .and_then(|_| self.path.parent())
    }

    pub fn model_folder(&self) -> Option<PathBuf> {
        self.folder()
            .map(|folder| folder.join(crate::models::FOLDER))
    }
}

pub fn in_plugin(plugin: &Plugin) -> Vec<Skill> {
    let source = Source::Plugin(plugin.name.clone());
    let mut skills = Vec::new();
    for directory in &plugin.skills {
        collect(directory, &source, &mut skills);
    }
    skills
}

fn collect(directory: &Path, source: &Source, skills: &mut Vec<Skill>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut children: Vec<_> = entries.filter_map(Result::ok).collect();
    children.sort_by_key(std::fs::DirEntry::file_name);
    for entry in children {
        if skills.len() >= MAX_SKILLS {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let (stem, path) = if file_type.is_dir() {
            let candidate = entry.path().join("SKILL.md");
            if !candidate.is_file() {
                continue;
            }
            (name, candidate)
        } else if file_type.is_file() && name.to_ascii_lowercase().ends_with(".md") {
            (name.trim_end_matches(".md").to_owned(), entry.path())
        } else {
            continue;
        };
        let Some(name) = normalize_name(&stem) else {
            tracing::warn!(path = %path.display(), "a skill name is not usable and was skipped");
            continue;
        };
        if skills.iter().any(|skill| skill.name == name) {
            continue;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > MAX_BODY_BYTES {
            tracing::warn!(path = %path.display(), "a skill is too large and was skipped");
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            tracing::warn!(path = %path.display(), "a skill is not utf-8 and was skipped");
            continue;
        };
        let (header, body) = split_front_matter(&text);
        let description = header
            .and_then(|header| field(header, "description"))
            .unwrap_or_else(|| first_line(body));
        let cut = description.chars().count() > MAX_DESCRIPTION_CHARS;
        let mut description: String = description.chars().take(MAX_DESCRIPTION_CHARS).collect();
        if cut {
            description.push('…');
        }
        skills.push(Skill {
            name,
            description,
            path,
            source: source.clone(),
        });
    }
}

pub fn split_front_matter(text: &str) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---") else {
        return (None, text);
    };
    let Some(rest) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    else {
        return (None, text);
    };
    let Some(index) = rest.find("\n---") else {
        return (None, text);
    };
    let header = &rest[..index];
    let after = &rest[index + 4..];
    let after = after.strip_prefix('\n').unwrap_or(after);
    (Some(header), after)
}

pub fn field(header: &str, key: &str) -> Option<String> {
    let lines: Vec<&str> = header.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let value = value.trim();
        let continuation: Vec<&str> = lines[index + 1..]
            .iter()
            .take_while(|next| next.trim().is_empty() || next.starts_with([' ', '\t']))
            .map(|next| next.trim())
            .filter(|next| !next.is_empty())
            .collect();
        let joined = if value.starts_with(['|', '>']) {
            continuation.join(" ")
        } else if continuation.is_empty() {
            value.to_owned()
        } else {
            format!("{value} {}", continuation.join(" "))
        };
        let cleaned = joined
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
            .to_owned();
        return (!cleaned.is_empty()).then_some(cleaned);
    }
    None
}

fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .map_or_else(|| "no description".to_owned(), str::to_owned)
}

pub fn normalize_name(raw: &str) -> Option<String> {
    let mut name = String::new();
    for character in raw.trim().chars() {
        let lowered: String = if character == '\u{130}' {
            "i".to_owned()
        } else {
            character.to_lowercase().collect()
        };
        for letter in lowered.chars() {
            if letter.is_alphanumeric() {
                name.push(letter);
            } else if !name.ends_with('-') {
                name.push('-');
            }
        }
    }
    let name = name.trim_matches('-').to_owned();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        return None;
    }
    Some(name)
}

pub fn index(skills: &[Skill]) -> String {
    let mut text = String::from(
        "These skills are installed so that you use them on your own. Before you start a task, go through this list; when a skill fits the task or a part of it, call the skill tool with its name to read the full instructions and follow them, even when the user does not mention the skill. The tool picks the version written for the model in use when the skill has one. Leave out only the skills that do not fit.",
    );
    for skill in skills {
        text.push_str("\n- ");
        text.push_str(&skill.name);
        text.push_str(": ");
        text.push_str(&skill.description);
    }
    text
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Source, discover, normalize_name, split_front_matter};

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("bh-ext-skills-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_skill(root: &std::path::Path, folder: &str, text: &str) {
        let directory = root.join(folder);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn the_front_matter_is_separate_from_the_body() {
        let (header, body) =
            split_front_matter("---\nname: demo\ndescription: does it\n---\nthe body\n");
        assert_eq!(header, Some("name: demo\ndescription: does it"));
        assert_eq!(body, "the body\n");
    }

    #[test]
    fn a_file_without_front_matter_is_all_body() {
        let (header, body) = split_front_matter("# Title\n\ntext\n");
        assert!(header.is_none());
        assert_eq!(body, "# Title\n\ntext\n");
    }

    #[test]
    fn a_project_skill_shadows_a_global_one() {
        let root = scratch("shadow");
        let global = root.join("config");
        write_skill(
            &global.join("skills"),
            "demo",
            "---\ndescription: global\n---\nglobal body\n",
        );
        let project = root.join("project");
        write_skill(
            &project.join(".barry").join("skills"),
            "demo",
            "---\ndescription: project\n---\nproject body\n",
        );
        let skills = discover(&global, Some(&project), &[]);
        let demo = skills.iter().find(|skill| skill.name == "demo").unwrap();
        assert_eq!(demo.source, Source::Project);
        assert_eq!(demo.description, "project");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_flat_markdown_file_is_a_skill() {
        let root = scratch("flat");
        let global = root.join("config");
        std::fs::create_dir_all(global.join("skills")).unwrap();
        std::fs::write(global.join("skills/review.md"), "# Review\n\ncheck it\n").unwrap();
        let skills = discover(&global, None, &[]);
        let review = skills.iter().find(|skill| skill.name == "review").unwrap();
        assert_eq!(review.description, "check it");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_name_is_lowered_and_dashed() {
        assert_eq!(
            normalize_name("Code Review"),
            Some("code-review".to_owned())
        );
        assert_eq!(normalize_name("  --x--  "), Some("x".to_owned()));
        assert_eq!(normalize_name("###"), None);
    }

    #[test]
    fn a_turkish_name_keeps_its_letters() {
        assert_eq!(
            normalize_name("Kitap Çekme"),
            Some("kitap-çekme".to_owned())
        );
        assert_eq!(normalize_name("İş Akışı"), Some("iş-akışı".to_owned()));
        assert_eq!(normalize_name("çğışöü"), Some("çğışöü".to_owned()));
    }

    #[test]
    fn a_block_scalar_description_is_read_whole() {
        let root = scratch("block");
        let global = root.join("config");
        write_skill(
            &global.join("skills"),
            "folded",
            "---\nname: folded\ndescription: >-\n  Does the first thing\n  and the second thing.\n---\nbody\n",
        );
        write_skill(
            &global.join("skills"),
            "plain",
            "---\ndescription: one line\nother: x\n---\nbody\n",
        );
        let skills = discover(&global, None, &[]);
        let folded = skills.iter().find(|skill| skill.name == "folded").unwrap();
        assert_eq!(
            folded.description,
            "Does the first thing and the second thing."
        );
        let plain = skills.iter().find(|skill| skill.name == "plain").unwrap();
        assert_eq!(plain.description, "one line");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_index_lists_every_skill() {
        let root = scratch("index");
        let global = root.join("config");
        write_skill(
            &global.join("skills"),
            "one",
            "---\ndescription: first\n---\nbody\n",
        );
        write_skill(
            &global.join("skills"),
            "two",
            "---\ndescription: second\n---\nbody\n",
        );
        let skills = discover(&global, None, &[]);
        let index = super::index(&skills);
        assert!(index.contains("- one: first"));
        assert!(index.contains("- two: second"));
        std::fs::remove_dir_all(root).ok();
    }
}
