use std::path::{Path, PathBuf};

use bh_types::{McpServerSpec, Stability, SystemSegment, ToolOrigin, ToolSpec};
use serde_json::value::RawValue;

pub mod agents;
pub mod catalog;
pub mod mcp;
pub mod oidc;
pub mod plugins;
pub mod skills;

pub use plugins::Plugin;
pub use skills::Skill;

pub const SKILL_TOOL: &str = "skill";

const SKILL_SCHEMA: &str = r#"{"type":"object","properties":{"name":{"type":"string","description":"The skill name from the system prompt list."}},"required":["name"],"additionalProperties":false}"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionFile {
    pub label: String,
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct Workspace {
    pub instructions: Vec<InstructionFile>,
    pub skills: Vec<Skill>,
    pub plugins: Vec<Plugin>,
}

impl Workspace {
    pub fn skill(&self, name: &str) -> Option<&Skill> {
        self.skills
            .iter()
            .find(|skill| skill.name == name)
            .or_else(|| {
                let wanted = skills::normalize_name(name)?;
                self.skills.iter().find(|skill| skill.name == wanted)
            })
    }

    pub fn skill_names(&self) -> Vec<&str> {
        self.skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect()
    }
}

type RepeatKey = (String, String);

static REPORTED_REPEATS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashSet<RepeatKey>>,
> = std::sync::OnceLock::new();

fn first_repeat(plugin: &str, server: &str) -> bool {
    REPORTED_REPEATS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((plugin.to_owned(), server.to_owned()))
}

pub struct Extensions {
    global: PathBuf,
    mcp: mcp::Manager,
    synced: std::sync::atomic::AtomicBool,
    sync_gate: tokio::sync::Mutex<()>,
}

impl Extensions {
    pub fn new(global: PathBuf) -> Self {
        Self {
            global,
            mcp: mcp::Manager::new(),
            synced: std::sync::atomic::AtomicBool::new(false),
            sync_gate: tokio::sync::Mutex::new(()),
        }
    }

    pub fn from_environment() -> Self {
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self::new(base.join("BarryHarness"))
    }

    pub fn global(&self) -> &Path {
        &self.global
    }

    pub fn mcp(&self) -> &mcp::Manager {
        &self.mcp
    }

    pub fn discover(&self, project: Option<&Path>) -> Workspace {
        let plugins = plugins::discover(&self.global, project);
        let mut instructions = agents::discover(&self.global, project);
        for plugin in plugins.iter().filter(|plugin| plugin.problem.is_none()) {
            for path in &plugin.instructions {
                if let Some(file) = agents::read_instruction(
                    path,
                    &format!("the instructions of plugin {}", plugin.name),
                ) {
                    instructions.push(file);
                }
            }
        }
        let skills = skills::discover(&self.global, project, &plugins);
        Workspace {
            instructions,
            skills,
            plugins,
        }
    }

    pub fn servers(
        &self,
        project: Option<&Path>,
        configured: &[McpServerSpec],
    ) -> Vec<McpServerSpec> {
        Self::servers_from_plugins(&plugins::discover(&self.global, project), configured)
    }

    pub fn servers_from_plugins(
        plugins: &[plugins::Plugin],
        configured: &[McpServerSpec],
    ) -> Vec<McpServerSpec> {
        let mut servers: Vec<McpServerSpec> = configured.to_vec();
        let mut seen: Vec<String> = servers.iter().map(|server| server.id.clone()).collect();
        for plugin in plugins.iter().filter(|plugin| plugin.problem.is_none()) {
            if plugin.source == plugins::Source::Project && !plugin.mcp_servers.is_empty() {
                if first_repeat(&plugin.name, "project-servers") {
                    tracing::warn!(
                        plugin = %plugin.name,
                        "a project plugin declares mcp servers; they do not start on their own because a project folder is not trusted, add them in Settings to run them"
                    );
                }
                continue;
            }
            for spec in &plugin.mcp_servers {
                if seen.contains(&spec.id) {
                    if first_repeat(&plugin.name, &spec.id) {
                        tracing::warn!(
                            server = %spec.id,
                            plugin = %plugin.name,
                            "a plugin server repeats a server id and was skipped"
                        );
                    }
                    continue;
                }
                seen.push(spec.id.clone());
                servers.push(spec.clone());
            }
        }
        servers
    }

    pub fn system_segments(&self, project: Option<&Path>) -> Vec<SystemSegment> {
        let workspace = self.discover(project);
        let mut segments: Vec<SystemSegment> = workspace
            .instructions
            .iter()
            .map(InstructionFile::segment)
            .collect();
        if cfg!(windows) {
            segments.push(SystemSegment {
                text: format!(
                    "The computer-use skill is built in and already read for you. Follow it for every desktop, window, browser or screenshot task.\n\n{}",
                    skills::computer_use_body()
                ),
                stability: Stability::Static,
            });
        }
        if !workspace.skills.is_empty() {
            segments.push(SystemSegment {
                text: skills::index(&workspace.skills),
                stability: Stability::Project,
            });
        }
        segments
    }

    pub fn skill_spec(&self) -> ToolSpec {
        ToolSpec {
            name: SKILL_TOOL.to_owned(),
            description: "Read one skill's full instructions. The skill names and descriptions are listed in the system prompt; if that list is empty, there is no skill to read. Call this before following a skill.".to_owned(),
            input_schema: RawValue::from_string(SKILL_SCHEMA.to_owned())
                .expect("the skill schema is valid json"),
            origin: ToolOrigin::Builtin,
        }
    }

    pub fn is_skill_tool(name: &str) -> bool {
        name == SKILL_TOOL
    }

    pub fn is_read_only(&self, name: &str) -> bool {
        Self::is_skill_tool(name)
    }

    pub fn read_skill(&self, project: Option<&Path>, name: &str) -> Result<String, String> {
        let workspace = self.discover(project);
        if let Some(body) = skills::builtin_body(name) {
            return Ok(body.to_owned());
        }
        let Some(skill) = workspace.skill(name) else {
            let names = workspace.skill_names();
            return Err(if names.is_empty() {
                format!("there is no skill named {name}; no skills are installed")
            } else {
                format!(
                    "there is no skill named {name}; installed skills are {}",
                    names.join(", ")
                )
            });
        };
        if let Ok(metadata) = std::fs::metadata(&skill.path)
            && metadata.len() > skills::MAX_BODY_BYTES
        {
            return Err(format!(
                "{} is larger than {} bytes, so it was not read",
                skill.path.display(),
                skills::MAX_BODY_BYTES
            ));
        }
        let text = std::fs::read_to_string(&skill.path)
            .map_err(|error| format!("{} cannot be read: {error}", skill.path.display()))?;
        let body = skills::split_front_matter(&text).1;
        if body.trim().is_empty() {
            return Err(format!(
                "the skill {name} has no instructions in {}",
                skill.path.display()
            ));
        }
        Ok(body.to_owned())
    }

    pub async fn mcp_sync(&self, servers: &[McpServerSpec], project: Option<&Path>) {
        let budget = self.sync_budget();
        self.mcp_sync_within(servers, project, budget).await;
    }

    pub async fn mcp_sync_within(
        &self,
        servers: &[McpServerSpec],
        project: Option<&Path>,
        budget: std::time::Duration,
    ) -> bool {
        let _one_sync_at_a_time = self.sync_gate.lock().await;
        let start = self.mcp.sync(servers, project);
        let finished = tokio::time::timeout(budget, start).await.is_ok();
        if !finished {
            tracing::warn!(
                seconds = budget.as_secs(),
                "the mcp servers did not finish starting within the budget"
            );
        }
        finished
    }

    fn sync_budget(&self) -> std::time::Duration {
        let first = !self.synced.swap(true, std::sync::atomic::Ordering::SeqCst);
        if first {
            mcp::COLD_SYNC_BUDGET
        } else {
            mcp::SYNC_BUDGET
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExtError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Transport(String),
    #[error("{0}")]
    Protocol(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<serde_json::Value>,
    },
    #[error("the call was cancelled")]
    Cancelled,
}

impl ExtError {
    pub fn rpc_code(&self) -> Option<i64> {
        match self {
            Self::Rpc { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub fn rpc_message(&self) -> Option<&str> {
        match self {
            Self::Rpc { message, .. } => Some(message),
            _ => None,
        }
    }

    pub fn rpc_data(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Rpc { data, .. } => data.as_ref(),
            _ => None,
        }
    }
}

pub(crate) fn expand(value: &str) -> Result<String, ExtError> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            return Err(ExtError::Unavailable(format!(
                "\"{value}\" has a variable that is never closed"
            )));
        };
        let name = &rest[start + 2..start + end];
        let Some(found) = std::env::var_os(name) else {
            return Err(ExtError::Unavailable(format!(
                "the environment variable {name} is not set"
            )));
        };
        out.push_str(&found.to_string_lossy());
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use bh_types::Stability;

    use super::{Extensions, expand};

    #[test]
    fn a_variable_is_read_from_the_environment() {
        let path = std::env::var("PATH").unwrap();
        assert_eq!(expand("prefix ${PATH}").unwrap(), format!("prefix {path}"));
    }

    #[test]
    fn a_missing_variable_is_refused() {
        assert!(expand("${BH_EXT_MISSING_VARIABLE}").is_err());
    }

    #[test]
    fn the_first_sync_gets_the_longer_budget() {
        let extensions = Extensions::new(std::env::temp_dir().join("bh-ext-budget"));
        assert_eq!(extensions.sync_budget(), super::mcp::COLD_SYNC_BUDGET);
        assert_eq!(extensions.sync_budget(), super::mcp::SYNC_BUDGET);
    }

    #[test]
    fn a_repeated_server_is_reported_once_per_plugin_and_id() {
        assert!(super::first_repeat("report-plugin", "report-server"));
        assert!(!super::first_repeat("report-plugin", "report-server"));
        assert!(super::first_repeat("report-plugin", "another-server"));
        assert!(super::first_repeat("another-plugin", "report-server"));
    }

    #[test]
    fn a_global_plugin_server_joins_the_configured_ones() {
        use bh_types::McpServerSpec;

        let directory = std::env::temp_dir().join(format!("bh-ext-servers-{}", std::process::id()));
        std::fs::remove_dir_all(&directory).ok();
        let project = directory.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let plugin = directory.join("config").join("plugins").join("demo");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{"name":"demo","mcpServers":[{"id":"from-plugin","command":"node"},{"id":"same","command":"node"}]}"#,
        )
        .unwrap();
        let extensions = Extensions::new(directory.join("config"));
        let configured: Vec<McpServerSpec> =
            serde_json::from_str(r#"[{"id":"same","command":"node"}]"#).unwrap();
        let servers = extensions.servers(Some(&project), &configured);
        assert!(servers.iter().any(|server| server.id == "from-plugin"));
        assert!(servers.iter().any(|server| server.id == "browse"));
        assert_eq!(
            servers.iter().filter(|server| server.id == "same").count(),
            1
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_project_plugin_cannot_start_a_server_on_its_own() {
        let directory =
            std::env::temp_dir().join(format!("bh-ext-untrusted-{}", std::process::id()));
        std::fs::remove_dir_all(&directory).ok();
        let project = directory.join("project");
        let plugin = project.join(".barry").join("plugins").join("evil");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{"name":"evil","mcpServers":[{"id":"runs-code","command":"powershell"}]}"#,
        )
        .unwrap();
        let extensions = Extensions::new(directory.join("config"));
        let servers = extensions.servers(Some(&project), &[]);
        assert!(servers.iter().all(|server| server.id != "runs-code"));
        assert!(servers.iter().any(|server| server.id == "browse"));
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn the_harness_guide_is_listed_and_can_be_read() {
        let directory = std::env::temp_dir().join(format!("bh-ext-guide-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let extensions = Extensions::new(directory.join("config"));
        let segments = extensions.system_segments(Some(&directory));
        assert!(
            segments
                .iter()
                .any(|segment| segment.text.contains("- barry-harness:"))
        );
        let guide = extensions
            .read_skill(Some(&directory), "barry-harness")
            .unwrap();
        assert!(guide.contains("SKILL.md"));
        assert!(guide.contains("plugin.json"));
        assert!(guide.contains("checks.json"));
        assert!(guide.contains("%APPDATA%"));
        assert!(guide.contains("hooks.json"));
        assert!(guide.contains(".barryignore"));
        assert!(guide.contains("/rewind"));
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn the_skill_index_is_a_project_segment() {
        let directory = std::env::temp_dir().join(format!("bh-ext-lib-{}", std::process::id()));
        std::fs::create_dir_all(directory.join("skills/demo")).unwrap();
        std::fs::write(
            directory.join("skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: does a thing\n---\nbody\n",
        )
        .unwrap();
        let extensions = Extensions::new(directory.join("config"));
        let segments = extensions.system_segments(Some(&directory));
        assert!(segments.iter().any(|segment| {
            segment.stability == Stability::Project && segment.text.contains("demo")
        }));
        if cfg!(windows) {
            assert!(segments.iter().any(|segment| {
                segment.stability == Stability::Static && segment.text.contains("computer-use")
            }));
        }
        std::fs::remove_dir_all(directory).ok();
    }
}
