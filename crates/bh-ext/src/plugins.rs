use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use bh_types::{McpServerSpec, McpTransport};
use serde::Deserialize;

pub const MAX_PLUGINS: usize = 32;
const MANIFEST: &str = "plugin.json";
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Global,
    Project,
    Builtin,
}

#[derive(Clone, Debug)]
pub struct Plugin {
    pub name: String,
    pub version: String,
    pub description: String,
    pub directory: PathBuf,
    pub source: Source,
    pub skills: Vec<PathBuf>,
    pub instructions: Vec<PathBuf>,
    pub mcp_servers: Vec<McpServerSpec>,
    pub problem: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    instructions: Vec<String>,
    #[serde(default)]
    mcp_servers: Vec<McpServerSpec>,
}

pub fn discover(global: &Path, project: Option<&Path>) -> Vec<Plugin> {
    let mut plugins: Vec<Plugin> = builtin();
    let mut roots = vec![(global.join("plugins"), Source::Global)];
    if let Some(project) = project {
        roots.push((project.join(".barry").join("plugins"), Source::Project));
    }
    for (root, source) in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        let mut children: Vec<_> = entries.filter_map(Result::ok).collect();
        children.sort_by_key(std::fs::DirEntry::file_name);
        for entry in children {
            if plugins.len() >= MAX_PLUGINS {
                break;
            }
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(plugin) = read_manifest(&entry.path(), source) else {
                continue;
            };
            if let Some(existing) = plugins
                .iter_mut()
                .find(|existing| existing.name == plugin.name)
            {
                if source == Source::Project && existing.source == Source::Global {
                    *existing = plugin;
                }
            } else {
                plugins.push(plugin);
            }
        }
    }
    plugins.sort_by(|left, right| left.name.cmp(&right.name));
    plugins
}

pub fn builtin() -> Vec<Plugin> {
    vec![Plugin {
        name: "browse".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        description: "Built-in: drive the real browser through the browse MCP server.".to_owned(),
        directory: PathBuf::new(),
        source: Source::Builtin,
        skills: Vec::new(),
        instructions: Vec::new(),
        mcp_servers: vec![browse_spec()],
        problem: None,
    }]
}

fn browse_spec() -> McpServerSpec {
    let installed = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|home| home.join(".local").join("bin").join("browse.exe"))
        .filter(|path| path.is_file());
    let (command, args) = installed.map_or_else(
        || {
            (
                "npx".to_owned(),
                vec![
                    "-y".to_owned(),
                    "@opencode/browse".to_owned(),
                    "mcp".to_owned(),
                ],
            )
        },
        |path| (path.display().to_string(), vec!["mcp".to_owned()]),
    );
    McpServerSpec {
        id: "browse".to_owned(),
        name: "browse".to_owned(),
        transport: McpTransport::Stdio,
        command,
        args,
        env: Vec::new(),
        url: String::new(),
        headers: Vec::new(),
        enabled: true,
        timeout_ms: 60_000,
        oauth: false,
    }
}

pub fn read_manifest(directory: &Path, source: Source) -> Option<Plugin> {
    let path = directory.join(MANIFEST);
    let folder = directory
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let metadata = fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let manifest: Manifest = match serde_json::from_str(&text) {
        Ok(manifest) => manifest,
        Err(error) => {
            return Some(Plugin {
                name: folder,
                version: String::new(),
                description: String::new(),
                directory: directory.to_path_buf(),
                source,
                skills: Vec::new(),
                instructions: Vec::new(),
                mcp_servers: Vec::new(),
                problem: Some(format!("{MANIFEST} cannot be read: {error}")),
            });
        }
    };
    let name = if manifest.name.trim().is_empty() {
        folder.clone()
    } else {
        manifest.name.trim().to_ascii_lowercase()
    };
    if name.is_empty()
        || name.len() > 64
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Some(Plugin {
            name: folder,
            version: manifest.version,
            description: manifest.description,
            directory: directory.to_path_buf(),
            source,
            skills: Vec::new(),
            instructions: Vec::new(),
            mcp_servers: Vec::new(),
            problem: Some("the plugin name must be lowercase letters, digits or dashes".to_owned()),
        });
    }
    let mut problems: Vec<String> = Vec::new();
    let mut skills = Vec::new();
    for relative in &manifest.skills {
        match contained(directory, relative) {
            Ok(path) if path.is_dir() => skills.push(path),
            Ok(path) => problems.push(format!("{} is not a folder", path.display())),
            Err(reason) => problems.push(reason),
        }
    }
    let mut instructions = Vec::new();
    for relative in &manifest.instructions {
        match contained(directory, relative) {
            Ok(path) if path.is_file() => instructions.push(path),
            Ok(path) => problems.push(format!("{} is not a file", path.display())),
            Err(reason) => problems.push(reason),
        }
    }
    let mut servers = Vec::new();
    for spec in manifest.mcp_servers {
        match spec.sanitized() {
            Some(spec) => servers.push(spec),
            None => problems.push("a servers entry is not a valid server".to_owned()),
        }
    }
    Some(Plugin {
        name,
        version: manifest.version.trim().to_owned(),
        description: manifest.description.trim().to_owned(),
        directory: directory.to_path_buf(),
        source,
        skills,
        instructions,
        mcp_servers: servers,
        problem: if problems.is_empty() {
            None
        } else {
            Some(problems.join("; "))
        },
    })
}

fn contained(directory: &Path, relative: &str) -> Result<PathBuf, String> {
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() {
        return Err(format!(
            "\"{relative}\" must be relative to the plugin folder"
        ));
    }
    if relative_path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(format!("\"{relative}\" must not leave the plugin folder"));
    }
    let root = directory
        .canonicalize()
        .map_err(|error| format!("the plugin folder cannot be read: {error}"))?;
    let target = directory
        .join(relative_path)
        .canonicalize()
        .map_err(|error| format!("\"{relative}\" cannot be read: {error}"))?;
    if !target.starts_with(&root) {
        return Err(format!("\"{relative}\" must stay inside the plugin folder"));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Source, discover};

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("bh-ext-plugins-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn plugin(root: &std::path::Path, name: &str, manifest: &str) {
        let directory = root.join("plugins").join(name);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("plugin.json"), manifest).unwrap();
    }

    #[test]
    fn a_valid_plugin_is_read() {
        let root = scratch("valid");
        plugin(
            &root,
            "demo",
            r#"{"name":"demo","version":"1.2.0","description":"d","skills":["skills"],"instructions":["AGENTS.md"]}"#,
        );
        let directory = root.join("plugins/demo");
        std::fs::create_dir_all(directory.join("skills")).unwrap();
        std::fs::write(directory.join("AGENTS.md"), "rules").unwrap();
        let plugins = discover(&root, None);
        let demo = plugins
            .iter()
            .find(|plugin| plugin.name == "demo")
            .expect("the demo plugin is listed");
        assert_eq!(demo.version, "1.2.0");
        assert!(demo.problem.is_none());
        assert_eq!(demo.skills.len(), 1);
        assert_eq!(demo.instructions.len(), 1);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_path_that_leaves_the_plugin_folder_is_refused() {
        let root = scratch("escape");
        plugin(
            &root,
            "demo",
            r#"{"name":"demo","skills":["../elsewhere"]}"#,
        );
        let plugins = discover(&root, None);
        let demo = plugins
            .iter()
            .find(|plugin| plugin.name == "demo")
            .expect("the demo plugin is listed");
        assert_eq!(demo.skills.len(), 0);
        assert!(demo.problem.is_some());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_project_plugin_shadows_a_global_one() {
        let root = scratch("shadow");
        let global = root.join("global");
        let project = root.join("project");
        plugin(&global, "demo", r#"{"name":"demo","version":"1"}"#);
        plugin(
            &project.join(".barry"),
            "demo",
            r#"{"name":"demo","version":"2"}"#,
        );
        let plugins = discover(&global, Some(&project));
        let demo = plugins
            .iter()
            .find(|plugin| plugin.name == "demo")
            .expect("the demo plugin is listed");
        assert_eq!(demo.version, "2");
        assert_eq!(demo.source, Source::Project);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_manifest_that_is_not_json_is_reported() {
        let root = scratch("broken");
        plugin(&root, "demo", "{");
        let plugins = discover(&root, None);
        let demo = plugins
            .iter()
            .find(|plugin| plugin.name == "demo")
            .expect("the broken plugin is still listed");
        assert!(demo.problem.is_some());
        std::fs::remove_dir_all(root).ok();
    }
}
