use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use bh_types::{McpServerSpec, ProviderSpec, sanitized_mcp_servers};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

pub const VERSION: u32 = 1;
pub const MIN_FONT_SCALE: f32 = 0.8;
pub const MAX_FONT_SCALE: f32 = 1.6;
pub const MIN_COMPACT_TOKENS: u32 = 4_000;
pub const MAX_COMPACT_TOKENS: u32 = 2_000_000;
pub const MIN_BUFFER_PERCENT: u8 = 1;
pub const MAX_BUFFER_PERCENT: u8 = 99;
pub const MIN_KEEP_TOKENS: u32 = 2_000;
pub const MAX_KEEP_TOKENS: u32 = 200_000;
pub const MIN_PREVIEW_CHARS: u16 = 40;
pub const MAX_PREVIEW_CHARS: u16 = 400;
const DEFAULT_PREVIEW_CHARS: u16 = 120;

const DEFAULT_PROVIDER: &str = "anthropic";
const BUILT_IN_PROVIDERS: [&str; 5] = [
    "anthropic",
    "openai",
    "gemini",
    "antigravity",
    "claude_code",
];
const MAX_PROVIDER_ID_LEN: usize = 40;
const MAX_CUSTOM_PROVIDERS: usize = 64;
const MAX_ENABLED_PROVIDERS: usize = 128;
const MAX_FALLBACKS: usize = 5;
pub const SHELLS: [&str; 5] = ["auto", "powershell", "pwsh", "cmd", "bash"];
pub const SANDBOX_MODES: [&str; 2] = ["off", "restricted"];
const MAX_AUTOMATIONS: usize = 20;
const MAX_WATCH_CHARS: usize = 300;
pub const PHONE_SERVER: &str = "https://ntfy.sh";
const MAX_EGRESS_HOSTS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompressionProfile {
    Disabled,
    Conservative,
    Balanced,
    #[default]
    Aggressive,
    Maximum,
    Custom,
}

pub const COMPRESSION_PROFILES: [&str; 6] = [
    "disabled",
    "conservative",
    "balanced",
    "aggressive",
    "maximum",
    "custom",
];

impl CompressionProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Conservative => "conservative",
            Self::Balanced => "balanced",
            Self::Aggressive => "aggressive",
            Self::Maximum => "maximum",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "disabled" => Some(Self::Disabled),
            "conservative" => Some(Self::Conservative),
            "balanced" => Some(Self::Balanced),
            "aggressive" => Some(Self::Aggressive),
            "maximum" => Some(Self::Maximum),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRules {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub permission_mode: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SaverSettings {
    pub model: String,
    pub simple_questions: bool,
    pub near_limit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PhoneSettings {
    pub enabled: bool,
    pub server: String,
    pub topic: String,
}

impl Default for PhoneSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            server: PHONE_SERVER.to_owned(),
            topic: String::new(),
        }
    }
}

impl PhoneSettings {
    fn sanitized(mut self) -> Self {
        let server = self.server.trim().trim_end_matches('/').to_owned();
        self.server = if server.starts_with("https://") || server.starts_with("http://") {
            server.chars().take(300).collect()
        } else {
            PHONE_SERVER.to_owned()
        };
        self.topic = self
            .topic
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(64)
            .collect();
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct CompactionSettings {
    pub auto: bool,
    pub buffer_percent: u8,
    pub keep_tokens: u32,
    pub filter_commands: bool,
    pub index_results: bool,
    pub history_tree: bool,
    pub selective_pruning: bool,
    pub batch_pruning: bool,
    pub preview_bytes: u32,
    pub protected_turns: u8,
    #[serde(default = "legacy_compression_profile")]
    pub profile: CompressionProfile,
    pub detect_commands: bool,
    pub native_filters: bool,
    pub generic_fallback: bool,
    pub allow_recovery: bool,
    pub track_savings: bool,
    pub compress_git: bool,
    pub compress_build: bool,
    pub compress_tests: bool,
    pub compress_diagnostics: bool,
    pub compress_packages: bool,
    pub compress_search: bool,
    pub compress_listings: bool,
    pub compress_infra: bool,
    pub compress_logs: bool,
    pub compress_mcp_text: bool,
    pub compress_web_text: bool,
}

fn legacy_compression_profile() -> CompressionProfile {
    CompressionProfile::Custom
}

impl CompactionSettings {
    pub fn apply_profile(&mut self) {
        match self.profile {
            CompressionProfile::Disabled => self.filter_commands = false,
            CompressionProfile::Conservative => {
                self.filter_commands = true;
                self.preview_bytes = self.preview_bytes.max(16_384);
            }
            CompressionProfile::Balanced => {
                self.filter_commands = true;
                self.preview_bytes = self.preview_bytes.max(8_192);
            }
            CompressionProfile::Aggressive | CompressionProfile::Maximum => {
                self.filter_commands = true;
            }
            CompressionProfile::Custom => {}
        }
    }

    fn sanitized(mut self) -> Self {
        self.buffer_percent = self
            .buffer_percent
            .clamp(MIN_BUFFER_PERCENT, MAX_BUFFER_PERCENT);
        self.preview_bytes = self.preview_bytes.clamp(2048, 131_072);
        self.protected_turns = self.protected_turns.clamp(1, 32);
        self.keep_tokens = self.keep_tokens.clamp(MIN_KEEP_TOKENS, MAX_KEEP_TOKENS);
        self.apply_profile();
        self
    }
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            auto: true,
            buffer_percent: 15,
            keep_tokens: 15_000,
            filter_commands: true,
            index_results: true,
            history_tree: true,
            selective_pruning: true,
            batch_pruning: true,
            preview_bytes: 12288,
            protected_turns: 2,
            profile: CompressionProfile::Aggressive,
            detect_commands: true,
            native_filters: true,
            generic_fallback: true,
            allow_recovery: true,
            track_savings: true,
            compress_git: true,
            compress_build: true,
            compress_tests: true,
            compress_diagnostics: true,
            compress_packages: true,
            compress_search: true,
            compress_listings: true,
            compress_infra: true,
            compress_logs: true,
            compress_mcp_text: true,
            compress_web_text: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    pub version: u32,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub system_prompt: String,
    pub font_scale: f32,
    #[serde(default)]
    pub keep_powershell_collapsed: bool,
    pub theme: String,
    pub permission_mode: String,
    #[serde(default)]
    pub skip_full_access_warning: bool,
    #[serde(default)]
    pub custom_tool_rules: Vec<String>,
    #[serde(default)]
    pub trio: TrioSettings,
    #[serde(default = "default_shell")]
    pub shell: String,
    #[serde(default)]
    pub elevated_shell: bool,
    #[serde(default = "default_sandbox")]
    pub sandbox: String,
    #[serde(default)]
    pub auto_format: bool,
    #[serde(default = "scan_default")]
    pub secret_scanning: bool,
    #[serde(default)]
    pub audit_log: bool,
    #[serde(default)]
    pub zero_data_retention: bool,
    #[serde(default)]
    pub idle_warming: IdleWarmingSettings,
    #[serde(default)]
    pub egress: EgressSettings,
    #[serde(default, deserialize_with = "lenient_list")]
    pub automations: Vec<AutomationSettings>,
    #[serde(default)]
    pub automations_background: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default)]
    pub enterprise: EnterpriseSettings,
    #[serde(default)]
    pub plan_mode: bool,
    #[serde(
        default,
        deserialize_with = "lenient_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tool_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool_hook: String,
    #[serde(default = "auto_memory_by_default")]
    pub auto_memory: bool,
    #[serde(
        default,
        deserialize_with = "lenient_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub fallback_models: Vec<String>,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default = "auto_check_updates_by_default")]
    pub auto_check_updates: bool,
    #[serde(default = "graphify_auto_by_default")]
    pub graphify_auto: bool,
    #[serde(default)]
    pub web_search: WebSearchSettings,
    #[serde(default)]
    pub notifications: NotificationsSettings,
    #[serde(default)]
    pub cache: CacheSettings,
    #[serde(default)]
    pub budget: BudgetSettings,
    #[serde(default)]
    pub logs: LogSettings,
    #[serde(default = "humanizer_by_default")]
    pub humanizer: bool,
    #[serde(default)]
    pub simple_replies: bool,
    #[serde(default)]
    pub professional_coding: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_tokens: Option<u32>,
    #[serde(default)]
    pub compaction: CompactionSettings,
    #[serde(default)]
    pub dictation: bh_types::ipc::DictationSettings,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub active_project: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_rules: BTreeMap<String, ProjectRules>,
    #[serde(default)]
    pub saver: SaverSettings,
    #[serde(default)]
    pub phone: PhoneSettings,
    #[serde(
        default,
        deserialize_with = "lenient_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub custom_providers: Vec<ProviderSpec>,
    #[serde(
        default,
        deserialize_with = "lenient_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub enabled_providers: Vec<String>,
    #[serde(default, deserialize_with = "lenient_list")]
    pub disabled_providers: Vec<String>,
    #[serde(
        default,
        deserialize_with = "lenient_list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub mcp_servers: Vec<McpServerSpec>,
    #[serde(default)]
    pub remote: RemoteSettings,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

pub const REMOTE_PORT_DEFAULT: u16 = 4891;
pub const REMOTE_BIND_LOCALHOST: &str = "localhost";
pub const REMOTE_BIND_SERVER: &str = "server";
pub const REMOTE_BIND_PROXY: &str = "proxy";
pub const REMOTE_BIND_SSH: &str = "ssh";

#[must_use]
pub fn remote_host(value: &str) -> Option<String> {
    let trimmed = value.trim().trim_end_matches('/');
    let host = trimmed
        .strip_prefix("https://")
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let literal = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(&host);
    if let Ok(ip) = literal.parse::<std::net::Ipv6Addr>() {
        return (!ip.is_loopback()
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && !ip.is_unicast_link_local()
            && ip.to_ipv4_mapped().is_none())
        .then(|| ip.to_string());
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return (!ip.is_unspecified()
            && !ip.is_multicast()
            && !ip.is_broadcast()
            && !ip.is_loopback())
        .then(|| ip.to_string());
    }
    let valid = host.len() <= 253
        && host.contains('.')
        && !host.ends_with(".localhost")
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        && host
            .rsplit('.')
            .next()?
            .bytes()
            .all(|c| c.is_ascii_alphabetic() || c == b'-')
        && !host.rsplit('.').next()?.starts_with("0x");
    valid.then_some(host)
}

pub const REMOTE_BIND_NETWORK: &str = "network";
pub const REMOTE_USERNAME_DEFAULT: &str = "barry";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RemoteSettings {
    pub enabled: bool,
    pub bind: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password_hash: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: REMOTE_BIND_LOCALHOST.to_owned(),
            host: String::new(),
            port: REMOTE_PORT_DEFAULT,
            username: REMOTE_USERNAME_DEFAULT.to_owned(),
            password_hash: String::new(),
        }
    }
}

impl RemoteSettings {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.host = remote_host(&self.host).unwrap_or_default();
        if !matches!(
            self.bind.as_str(),
            REMOTE_BIND_LOCALHOST | REMOTE_BIND_NETWORK
        ) && (!matches!(
            self.bind.as_str(),
            REMOTE_BIND_SERVER | REMOTE_BIND_PROXY | REMOTE_BIND_SSH
        ) || self.host.is_empty())
        {
            REMOTE_BIND_LOCALHOST.clone_into(&mut self.bind);
        }
        if self.port < 1024 && self.port != 443
            || self.port == 443 && self.bind == REMOTE_BIND_PROXY
        {
            self.port = REMOTE_PORT_DEFAULT;
        }
        let username: String = self
            .username
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .take(64)
            .collect();
        self.username = if username.is_empty() {
            REMOTE_USERNAME_DEFAULT.to_owned()
        } else {
            username
        };
        let password_hash = self.password_hash.trim().to_owned();
        self.password_hash = password_hash;
        if !valid_password_hash(&self.password_hash) {
            self.password_hash = String::new();
        }
        self
    }

    #[must_use]
    pub fn password_set(&self) -> bool {
        valid_password_hash(&self.password_hash)
    }

    #[must_use]
    pub fn public_url(&self) -> Option<String> {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match self.bind.as_str() {
            REMOTE_BIND_PROXY => Some(format!("https://{host}/")),
            REMOTE_BIND_SERVER if self.port == 443 => Some(format!("https://{host}/")),
            REMOTE_BIND_SERVER => Some(format!("https://{host}:{}/", self.port)),
            _ => None,
        }
    }

    #[must_use]
    pub fn listen_address(&self) -> &'static str {
        if matches!(self.bind.as_str(), REMOTE_BIND_NETWORK | REMOTE_BIND_SERVER) {
            "::"
        } else {
            "127.0.0.1"
        }
    }
}

#[must_use]
pub fn valid_password_hash(value: &str) -> bool {
    let mut parts = value.split('$');
    let (Some(scheme), Some(iterations), Some(salt), Some(hash), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return false;
    };
    scheme == "pbkdf2-sha256"
        && iterations
            .parse::<u32>()
            .is_ok_and(|count| (100_000..=2_000_000).contains(&count))
        && salt.len() >= 16
        && hash.len() >= 32
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebSearchSettings {
    pub provider: String,
    pub endpoint: String,
    pub max_results: u8,
}

impl Default for WebSearchSettings {
    fn default() -> Self {
        Self {
            provider: "duckduckgo".to_owned(),
            endpoint: String::new(),
            max_results: 6,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct NotificationsSettings {
    pub enabled: bool,
    pub on_reply: bool,
    pub on_question: bool,
    pub on_error: bool,
    pub on_approval: bool,
    pub only_when_unfocused: bool,
    pub sound: bool,
    pub preview: bool,
    pub preview_chars: u16,
}

impl Default for NotificationsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            on_reply: true,
            on_question: true,
            on_error: true,
            on_approval: true,
            only_when_unfocused: true,
            sound: true,
            preview: true,
            preview_chars: DEFAULT_PREVIEW_CHARS,
        }
    }
}

pub const LOG_LEVELS: [&str; 5] = ["errors", "warnings", "normal", "detailed", "everything"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LogSettings {
    pub level: String,
    pub max_file_mb: u32,
    pub files_kept: u32,
    pub tool_details: bool,
    pub frontend: bool,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            level: "normal".to_owned(),
            max_file_mb: 5,
            files_kept: 3,
            tool_details: false,
            frontend: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IdleWarmingSettings {
    pub enabled: bool,
    pub interval_minutes: u32,
}

impl Default for IdleWarmingSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 15,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EgressSettings {
    #[serde(default = "scan_default")]
    pub block_private: bool,
    pub allow_hosts: Vec<String>,
}

impl Default for EgressSettings {
    fn default() -> Self {
        Self {
            block_private: true,
            allow_hosts: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutomationSettings {
    pub id: String,
    pub prompt: String,
    pub minutes: u32,
    pub recurring: bool,
    pub paused: bool,
    pub due: u64,
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sent: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
}

impl Default for AutomationSettings {
    fn default() -> Self {
        Self {
            id: String::new(),
            prompt: String::new(),
            minutes: 15,
            recurring: false,
            paused: false,
            due: 0,
            project: None,
            last_sent: None,
            watch: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct EnterpriseSettings {
    pub sso_required: bool,
    pub sso_issuer: String,
    pub sso_client_id: String,
    pub sso_scopes: String,
}

impl Default for EnterpriseSettings {
    fn default() -> Self {
        Self {
            sso_required: false,
            sso_issuer: String::new(),
            sso_client_id: String::new(),
            sso_scopes: "openid profile email".to_owned(),
        }
    }
}

impl LogSettings {
    fn sanitized(mut self) -> Self {
        if !LOG_LEVELS.contains(&self.level.as_str()) {
            tracing::warn!("the log level is unknown, using normal");
            "normal".clone_into(&mut self.level);
        }
        self.max_file_mb = self.max_file_mb.clamp(1, 100);
        self.files_kept = self.files_kept.clamp(1, 20);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct CacheSettings {
    pub extended_retention: bool,
    pub warm_prefix: bool,
    pub stored_continuation: bool,
    pub enabled: bool,
    pub long_ttl: bool,
    pub compatible: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BudgetSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day_usd: Option<f64>,
}

impl BudgetSettings {
    pub fn conversation(self) -> Option<u64> {
        micros(self.conversation_usd)
    }

    pub fn day(self) -> Option<u64> {
        micros(self.day_usd)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn micros(dollars: Option<f64>) -> Option<u64> {
    dollars
        .filter(|dollars| *dollars > 0.0 && *dollars <= 1_000_000.0)
        .map(|dollars| (dollars * 1_000_000.0).round() as u64)
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            long_ttl: true,
            extended_retention: false,
            warm_prefix: false,
            stored_continuation: false,
            compatible: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrioSettings {
    pub enabled: bool,
    pub collections: TrioCollections,
    pub automation_level: String,
    pub agents: TrioAgentSettings,
    pub learning_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrioAgentSettings {
    pub enabled: bool,
    pub tool_access: String,
    pub models: std::collections::BTreeMap<String, RoleModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoleModel {
    pub provider: String,
    pub model: String,
}

impl Default for TrioAgentSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            tool_access: "role".to_owned(),
            models: std::collections::BTreeMap::new(),
        }
    }
}

impl TrioAgentSettings {
    pub fn target(&self, role: &str) -> Result<Option<&RoleModel>, &'static str> {
        if !matches!(
            role,
            "researcher" | "architect" | "implementer" | "reviewer" | "tester"
        ) {
            return Err("This agent role is not supported.");
        }
        let Some(target) = self.models.get(role) else {
            return Ok(None);
        };
        if target.provider.is_empty() || target.model.is_empty() {
            return Err("Choose a provider and model for this role.");
        }
        if target.provider.len() > 128
            || target.model.len() > 256
            || target.provider.trim() != target.provider
            || target.model.trim() != target.model
            || target.provider.chars().any(char::is_control)
            || target.model.chars().any(char::is_control)
        {
            return Err("The role provider or model is not valid.");
        }
        Ok(Some(target))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrioCollections {
    pub superpowers: bool,
    pub gsd: bool,
    pub ponytail: bool,
}

impl Default for TrioCollections {
    fn default() -> Self {
        Self {
            superpowers: true,
            gsd: true,
            ponytail: true,
        }
    }
}

impl Default for TrioSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            collections: TrioCollections::default(),
            automation_level: "suggest".to_owned(),
            agents: TrioAgentSettings::default(),
            learning_enabled: true,
        }
    }
}

const TRIO_LEVELS: [&str; 2] = ["suggest", "auto"];
const TRIO_TOOL_ACCESS: [&str; 3] = ["role", "write", "read_only"];

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            provider: DEFAULT_PROVIDER.to_owned(),
            model: "claude-opus-5-5".to_owned(),
            effort: "high".to_owned(),
            system_prompt: String::new(),
            font_scale: 1.0,
            keep_powershell_collapsed: false,
            theme: "system".to_owned(),
            permission_mode: "ask".to_owned(),
            skip_full_access_warning: false,
            custom_tool_rules: Vec::new(),
            trio: TrioSettings::default(),
            shell: default_shell(),
            elevated_shell: false,
            sandbox: default_sandbox(),
            auto_format: false,
            secret_scanning: true,
            audit_log: false,
            zero_data_retention: false,
            idle_warming: IdleWarmingSettings::default(),
            egress: EgressSettings::default(),
            automations: Vec::new(),
            automations_background: false,
            close_to_tray: false,
            enterprise: EnterpriseSettings::default(),
            plan_mode: false,
            tool_rules: Vec::new(),
            tool_hook: String::new(),
            auto_memory: true,
            fallback_models: Vec::new(),
            auto_update: false,
            auto_check_updates: true,
            graphify_auto: true,
            web_search: WebSearchSettings::default(),
            notifications: NotificationsSettings::default(),
            cache: CacheSettings::default(),
            budget: BudgetSettings::default(),
            logs: LogSettings::default(),
            humanizer: true,
            simple_replies: false,
            professional_coding: false,
            compact_tokens: None,
            compaction: CompactionSettings::default(),
            dictation: bh_types::ipc::DictationSettings::default(),
            projects: Vec::new(),
            active_project: None,
            project_rules: BTreeMap::new(),
            saver: SaverSettings::default(),
            phone: PhoneSettings::default(),
            custom_providers: Vec::new(),
            enabled_providers: Vec::new(),
            disabled_providers: Vec::new(),
            mcp_servers: Vec::new(),
            remote: RemoteSettings::default(),
            extra: serde_json::Map::new(),
        }
    }
}

impl Settings {
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.version = VERSION;
        if !self.font_scale.is_finite() {
            self.font_scale = 1.0;
        }
        self.font_scale = self.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE);
        if !SHELLS.contains(&self.shell.as_str()) {
            self.shell = default_shell();
        }
        if !TRIO_LEVELS.contains(&self.trio.automation_level.as_str()) {
            tracing::warn!("the trio automation level is unknown, falling back to suggest");
            "suggest".clone_into(&mut self.trio.automation_level);
        }
        if !TRIO_TOOL_ACCESS.contains(&self.trio.agents.tool_access.as_str()) {
            tracing::warn!("the trio assistant tool access is unknown, falling back to role");
            "role".clone_into(&mut self.trio.agents.tool_access);
        }
        self.dictation.normalize();
        self.compact_tokens = self.compact_tokens.and_then(|tokens| {
            if tokens == 0 {
                return None;
            }
            Some(tokens.clamp(MIN_COMPACT_TOKENS, MAX_COMPACT_TOKENS))
        });
        self.compaction = self.compaction.sanitized();
        if !matches!(
            self.web_search.provider.as_str(),
            "duckduckgo" | "bing" | "searx" | "disabled"
        ) {
            tracing::warn!("the web search provider is unknown, falling back to DuckDuckGo");
            "duckduckgo".clone_into(&mut self.web_search.provider);
        }
        self.web_search.max_results = self.web_search.max_results.clamp(1, 10);
        self.notifications.preview_chars = self
            .notifications
            .preview_chars
            .clamp(MIN_PREVIEW_CHARS, MAX_PREVIEW_CHARS);
        self.web_search.endpoint = self.web_search.endpoint.trim().chars().take(500).collect();
        self.custom_providers = sanitized_custom_providers(self.custom_providers);
        self.fallback_models = sanitized_fallbacks(self.fallback_models);
        self.logs = self.logs.sanitized();
        if !SANDBOX_MODES.contains(&self.sandbox.as_str()) {
            tracing::warn!("the sandbox mode is unknown, turning the sandbox off");
            default_sandbox().clone_into(&mut self.sandbox);
        }
        self.idle_warming.interval_minutes = self.idle_warming.interval_minutes.clamp(1, 1440);
        self.egress.allow_hosts = self
            .egress
            .allow_hosts
            .into_iter()
            .map(|host| host.trim().to_ascii_lowercase())
            .filter(|host| {
                !host.is_empty()
                    && host.len() <= 253
                    && host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '*'))
            })
            .take(MAX_EGRESS_HOSTS)
            .collect();
        self.automations = self
            .automations
            .into_iter()
            .filter(automation_valid)
            .take(MAX_AUTOMATIONS)
            .collect();
        self = self.with_known_projects();
        self.enabled_providers = sanitized_enabled_providers(self.enabled_providers);
        self.disabled_providers = sanitized_enabled_providers(self.disabled_providers);
        self.remote = self.remote.sanitized();
        let (servers, refused) = sanitized_mcp_servers(self.mcp_servers);
        for (index, reason) in refused {
            tracing::warn!(index, %reason, "dropping an mcp server entry");
        }
        self.mcp_servers = servers;
        if !self.defines_provider(&self.provider) {
            tracing::warn!("the selected provider is not defined, falling back to the default");
            DEFAULT_PROVIDER.clone_into(&mut self.provider);
        }
        self
    }

    fn with_known_projects(mut self) -> Self {
        self.phone = self.phone.sanitized();
        self.saver.model = match fallback_target(self.saver.model.trim()) {
            Some((provider, model)) => format!("{provider}/{model}"),
            None => String::new(),
        };
        let known: HashSet<&str> = self
            .projects
            .iter()
            .map(|project| project.id.as_str())
            .collect();
        self.project_rules
            .retain(|id, rules| known.contains(id.as_str()) && !rules.model.trim().is_empty());
        self.enterprise.sso_issuer = self
            .enterprise
            .sso_issuer
            .trim()
            .chars()
            .take(500)
            .collect();
        self.enterprise.sso_client_id = self
            .enterprise
            .sso_client_id
            .trim()
            .chars()
            .take(200)
            .collect();
        self.enterprise.sso_scopes = self
            .enterprise
            .sso_scopes
            .split_whitespace()
            .take(20)
            .collect::<Vec<_>>()
            .join(" ");
        self
    }

    #[must_use]
    pub fn for_project(mut self, project: Option<&str>) -> Self {
        let Some(rules) = project.and_then(|id| self.project_rules.get(id)).cloned() else {
            return self;
        };
        if self.defines_provider(&rules.provider) {
            self.provider = rules.provider;
            self.model = rules.model;
            self.effort = rules.effort;
        }
        self.permission_mode = rules.permission_mode;
        self
    }

    #[must_use]
    pub fn defines_provider(&self, id: &str) -> bool {
        BUILT_IN_PROVIDERS.contains(&id)
            || self.custom_providers.iter().any(|spec| spec.id == id)
            || self.enabled_providers.iter().any(|enabled| enabled == id)
    }
}

fn default_shell() -> String {
    "auto".to_owned()
}

fn default_sandbox() -> String {
    "off".to_owned()
}

const fn scan_default() -> bool {
    true
}

fn automation_valid(item: &AutomationSettings) -> bool {
    let id_ok = !item.id.is_empty()
        && item.id.len() <= 64
        && item
            .id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    let prompt_ok = !item.prompt.trim().is_empty()
        && item.prompt.chars().count() <= 4000
        && !item.prompt.chars().any(char::is_control);
    let watch_ok = item.watch.as_deref().is_none_or(|watch| {
        !watch.trim().is_empty()
            && watch.chars().count() <= MAX_WATCH_CHARS
            && !watch.chars().any(char::is_control)
    });
    id_ok && prompt_ok && watch_ok && (1..=525_600).contains(&item.minutes)
}

fn graphify_auto_by_default() -> bool {
    true
}

fn auto_check_updates_by_default() -> bool {
    true
}

fn auto_memory_by_default() -> bool {
    true
}

fn humanizer_by_default() -> bool {
    true
}

pub fn is_provider_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() <= MAX_PROVIDER_ID_LEN
        && bytes
            .first()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn sanitized_custom_providers(specs: Vec<ProviderSpec>) -> Vec<ProviderSpec> {
    let mut seen: HashSet<String> = BUILT_IN_PROVIDERS.iter().map(|&id| id.to_owned()).collect();
    let mut kept = Vec::new();
    for (index, spec) in specs.into_iter().enumerate() {
        if spec.validate().is_err() {
            tracing::warn!(index, "dropping an invalid custom provider");
        } else if !seen.insert(spec.id.clone()) {
            tracing::warn!(index, "dropping a custom provider with a duplicate id");
        } else if kept.len() == MAX_CUSTOM_PROVIDERS {
            tracing::warn!(index, "dropping a custom provider beyond the limit");
        } else {
            kept.push(spec);
        }
    }
    kept
}

pub fn fallback_target(entry: &str) -> Option<(&str, &str)> {
    let (provider, model) = entry.trim().split_once('/')?;
    let valid = !provider.is_empty()
        && !model.trim().is_empty()
        && entry.len() <= 256
        && !entry.chars().any(char::is_control);
    valid.then_some((provider.trim(), model.trim()))
}

fn sanitized_fallbacks(entries: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.trim().to_owned();
        if fallback_target(&entry).is_some() && !kept.contains(&entry) && kept.len() < MAX_FALLBACKS
        {
            kept.push(entry);
        }
    }
    kept
}

fn sanitized_enabled_providers(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for (index, id) in ids.into_iter().enumerate() {
        if !is_provider_id(&id) && !BUILT_IN_PROVIDERS.contains(&id.as_str()) {
            tracing::warn!(
                index,
                "dropping an enabled provider entry that is not a valid id"
            );
        } else if !seen.insert(id.clone()) {
            tracing::warn!(index, "dropping a duplicate enabled provider entry");
        } else if kept.len() == MAX_ENABLED_PROVIDERS {
            tracing::warn!(index, "dropping an enabled provider entry beyond the limit");
        } else {
            kept.push(id);
        }
    }
    kept
}

fn lenient_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let serde_json::Value::Array(items) = serde_json::Value::deserialize(deserializer)? else {
        tracing::warn!("dropping a settings list that is not an array");
        return Ok(Vec::new());
    };
    Ok(items
        .into_iter()
        .enumerate()
        .filter_map(|(index, item)| {
            serde_json::from_value(item)
                .inspect_err(|error| {
                    tracing::warn!(
                        index,
                        category = ?error.classify(),
                        "dropping a settings list entry that cannot be read"
                    );
                })
                .ok()
        })
        .collect())
}

pub fn settings_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("BarryHarness").join("settings.json")
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Stale,
    Reloaded,
    Failed(String),
}

#[derive(Debug)]
pub struct Config {
    path: PathBuf,
    settings: Settings,
    unread: bool,
    revision: u64,
}

impl Config {
    pub fn open() -> Self {
        Self::open_at(settings_path())
    }

    pub fn open_at(path: PathBuf) -> Self {
        let (settings, unread) = load_from(&path);
        Self {
            path,
            settings,
            unread,
            revision: 0,
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_unreadable(&self) -> bool {
        self.unread
    }

    pub fn write(&mut self, base: u64, settings: Settings) -> Result<(), Refused> {
        if base != self.revision {
            return Err(Refused::Stale);
        }
        self.replace(settings)
    }

    pub fn replace(&mut self, settings: Settings) -> Result<(), Refused> {
        if self.unread {
            let (disk, unread) = load_from(&self.path);
            if unread {
                return Err(Refused::Failed(format!(
                    "{} still cannot be read, so it is not replaced. Move or delete this file to continue with default settings.",
                    self.path.display()
                )));
            }
            self.settings = disk;
            self.unread = false;
            self.revision += 1;
            return Err(Refused::Reloaded);
        }
        let settings = settings.sanitized();
        write_to(&self.path, &settings).map_err(Refused::Failed)?;
        self.settings = settings;
        self.revision += 1;
        Ok(())
    }
}

enum Stored {
    Missing,
    Readable(Box<Settings>),
    Unreadable,
}

fn stored(path: &Path) -> Stored {
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stored::Missing,
        Err(_) => Stored::Unreadable,
        Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
            Ok(settings) => Stored::Readable(Box::new(settings)),
            Err(_) => Stored::Unreadable,
        },
    }
}

fn load_from(path: &Path) -> (Settings, bool) {
    match stored(path) {
        Stored::Missing => (Settings::default(), false),
        Stored::Readable(settings) => (settings.sanitized(), false),
        Stored::Unreadable => {
            tracing::warn!(path = %path.display(), "the settings file could not be read and was left unchanged");
            (Settings::default(), true)
        }
    }
}

fn write_to(path: &Path, settings: &Settings) -> Result<(), String> {
    let settings = settings.clone().sanitized();
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    }
    if matches!(stored(path), Stored::Unreadable) {
        return Err(format!(
            "{} cannot be read and was left unchanged",
            path.display()
        ));
    }
    let text = serde_json::to_string_pretty(&settings)
        .map_err(|error| format!("cannot encode the settings: {error}"))?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, text)
        .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
    fs::rename(&temporary, path)
        .map_err(|error| format!("cannot replace {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn remote_server_methods_separate_listener_and_public_address() {
        for (method, port, listen, url) in [
            ("server", 443, "::", Some("https://barry.example.org/")),
            (
                "server",
                4891,
                "::",
                Some("https://barry.example.org:4891/"),
            ),
            (
                "proxy",
                4891,
                "127.0.0.1",
                Some("https://barry.example.org/"),
            ),
            ("ssh", 4891, "127.0.0.1", None),
        ] {
            let settings = super::RemoteSettings {
                bind: method.into(),
                host: "https://Barry.Example.org/".into(),
                port,
                ..Default::default()
            }
            .sanitized();
            assert_eq!(settings.bind, method);
            assert_eq!(settings.listen_address(), listen);
            assert_eq!(settings.public_url().as_deref(), url);
            let saved = serde_json::to_string(&settings).unwrap();
            assert_eq!(
                serde_json::from_str::<super::RemoteSettings>(&saved)
                    .unwrap()
                    .sanitized(),
                settings
            );
        }
    }

    #[test]
    fn remote_ipv6_urls_use_brackets_and_keep_ssh_hosts_unbracketed() {
        for value in ["2001:db8::12", "https://[2001:db8::12]/"] {
            let mut settings = super::RemoteSettings {
                bind: "server".into(),
                host: value.into(),
                port: 4891,
                ..Default::default()
            }
            .sanitized();
            assert_eq!(settings.host, "2001:db8::12");
            assert_eq!(
                settings.public_url().unwrap(),
                "https://[2001:db8::12]:4891/"
            );
            settings.bind = "proxy".into();
            assert_eq!(settings.public_url().unwrap(), "https://[2001:db8::12]/");
        }
        for value in [
            "::",
            "::1",
            "ff02::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "[::1]:443",
        ] {
            assert!(super::remote_host(value).is_none());
        }
    }

    #[test]
    fn remote_server_rejects_invalid_destinations_without_exposing_a_listener() {
        assert_eq!(
            super::remote_host("203.0.113.42").as_deref(),
            Some("203.0.113.42")
        );
        for host in [
            "",
            "bad..host",
            "-bad.host",
            "127.0.0.1",
            "0.0.0.0",
            "example.com:1234",
            "user@example.com",
            "example.org/path",
            "bad.host#pair",
            "example.org;whoami",
            "http://example.com",
        ] {
            assert!(super::remote_host(host).is_none());
            let settings = super::RemoteSettings {
                bind: "server".into(),
                host: host.into(),
                ..Default::default()
            }
            .sanitized();
            assert_eq!(settings.listen_address(), "127.0.0.1");
            assert_eq!(settings.public_url(), None);
        }
    }

    use std::path::PathBuf;

    use bh_types::{McpServerSpec, McpTransport};

    use super::{Config, ProjectEntry, Refused, Settings, TrioSettings};

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("bh-config-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn kept_copies(directory: &std::path::Path, path: &std::path::Path) -> Vec<Vec<u8>> {
        std::fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|candidate| candidate != path)
            .map(|candidate| std::fs::read(candidate).unwrap())
            .collect()
    }

    #[cfg(windows)]
    fn locked(path: &std::path::Path, share: u32) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(share)
            .open(path)
            .unwrap()
    }

    #[test]
    fn log_settings_are_clamped_and_an_unknown_level_falls_back() {
        let settings = Settings {
            logs: super::LogSettings {
                level: "loud".to_owned(),
                max_file_mb: 0,
                files_kept: 500,
                ..super::LogSettings::default()
            },
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.logs.level, "normal");
        assert_eq!(settings.logs.max_file_mb, 1);
        assert_eq!(settings.logs.files_kept, 20);
        let kept = Settings::default().sanitized();
        assert_eq!(kept.logs, super::LogSettings::default());
    }

    #[test]
    fn fallback_models_keep_only_valid_unique_provider_model_pairs() {
        let settings = Settings {
            fallback_models: vec![
                " openai/gpt-5 ".to_owned(),
                "openai/gpt-5".to_owned(),
                "no-slash".to_owned(),
                "/model".to_owned(),
                "openrouter/anthropic/claude-sonnet".to_owned(),
            ],
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(
            settings.fallback_models,
            vec!["openai/gpt-5", "openrouter/anthropic/claude-sonnet"]
        );
        assert_eq!(
            super::fallback_target("openrouter/anthropic/claude-sonnet"),
            Some(("openrouter", "anthropic/claude-sonnet"))
        );
    }

    #[test]
    fn the_claude_code_provider_survives_sanitizing() {
        let settings = Settings {
            provider: "claude_code".to_owned(),
            enabled_providers: vec!["claude_code".to_owned()],
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.provider, "claude_code");
        assert_eq!(settings.enabled_providers, vec!["claude_code".to_owned()]);
    }

    fn prompted(text: &str) -> Settings {
        Settings {
            system_prompt: text.to_owned(),
            ..Settings::default()
        }
    }

    #[test]
    fn notifications_default_to_on_but_quiet_while_watching() {
        let settings = Settings::default().sanitized();
        assert!(settings.notifications.enabled);
        assert!(settings.notifications.on_reply);
        assert!(settings.notifications.on_question);
        assert!(settings.notifications.on_error);
        assert!(settings.notifications.only_when_unfocused);
        assert!(settings.notifications.sound);
        assert!(settings.notifications.preview);
        assert_eq!(settings.notifications.preview_chars, 120);
    }

    #[test]
    fn a_preview_length_outside_the_range_is_clamped() {
        let mut settings = Settings::default();
        settings.notifications.preview_chars = 10;
        assert_eq!(settings.clone().sanitized().notifications.preview_chars, 40);
        settings.notifications.preview_chars = 9_000;
        assert_eq!(settings.sanitized().notifications.preview_chars, 400);
    }

    #[test]
    fn an_old_settings_file_without_notifications_still_loads() {
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value.as_object_mut().unwrap().remove("notifications");
        let parsed: Settings = serde_json::from_value(value).unwrap();
        assert!(parsed.notifications.enabled);
        assert_eq!(parsed.notifications.preview_chars, 120);
    }

    #[test]
    fn a_settings_file_that_is_not_utf8_is_kept_byte_for_byte() {
        let directory = scratch("utf16");
        let path = directory.join("settings.json");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "{\"provider\":\"openai\"}".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        let mut config = Config::open_at(path.clone());
        assert_eq!(config.settings(), &Settings::default());
        assert!(config.replace(Settings::default()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn saving_over_a_file_that_became_unreadable_keeps_it_first() {
        let directory = scratch("save-over");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        std::fs::write(&path, b"\xC3\x28 not utf8").unwrap();
        assert!(config.replace(Settings::default()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"\xC3\x28 not utf8");
        std::fs::remove_dir_all(directory).ok();
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_that_cannot_be_set_aside_is_not_replaced() {
        let directory = scratch("locked");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ broken").unwrap();
        let lock = locked(&path, 0);
        let mut config = Config::open_at(path.clone());
        let Err(Refused::Failed(message)) = config.replace(Settings::default()) else {
            panic!("the save was not refused");
        };
        assert!(message.contains("Move or delete this file"));
        drop(lock);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ broken");
        assert_eq!(kept_copies(&directory, &path), Vec::<Vec<u8>>::new());
        std::fs::remove_dir_all(directory).ok();
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_renamed_is_copied_aside() {
        let directory = scratch("copied");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ broken").unwrap();
        let lock = locked(&path, 1);
        assert_eq!(
            Config::open_at(path.clone()).settings(),
            &Settings::default()
        );
        drop(lock);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ broken");
        assert_eq!(kept_copies(&directory, &path), Vec::<Vec<u8>>::new());
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_unreadable_settings_file_is_kept_aside_instead_of_overwritten() {
        let directory = scratch("unreadable");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ \"projects\": [ broken").unwrap();
        let mut config = Config::open_at(path.clone());
        assert_eq!(config.settings(), &Settings::default());
        let mut settings = Settings::default();
        settings.projects.push(ProjectEntry {
            id: "p".to_owned(),
            name: "p".to_owned(),
            path: "p".to_owned(),
        });
        assert!(config.replace(settings).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{ \"projects\": [ broken");
        std::fs::remove_dir_all(directory).ok();
    }

    #[cfg(windows)]
    #[test]
    fn a_stale_write_after_a_reload_cannot_overwrite_the_file() {
        let directory = scratch("locked-valid");
        let path = directory.join("settings.json");
        let written = prompted("user wrote this");
        Config::open_at(path.clone())
            .replace(written.clone())
            .unwrap();
        let original = std::fs::read(&path).unwrap();
        let lock = locked(&path, 0);
        let mut config = Config::open_at(path.clone());
        let base = config.revision();
        assert_eq!(config.settings(), &Settings::default());
        assert!(matches!(
            config.write(base, prompted("first try")),
            Err(Refused::Failed(_))
        ));
        drop(lock);
        assert_eq!(
            config.write(base, prompted("second try")),
            Err(Refused::Reloaded)
        );
        assert_eq!(config.settings(), &written);
        assert_eq!(
            config.write(base, prompted("repeated on the old base")),
            Err(Refused::Stale)
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let mut change = config.settings().clone();
        change.theme = "dark".to_owned();
        config.write(config.revision(), change).unwrap();
        let reopened = Config::open_at(path.clone());
        assert_eq!(reopened.settings().system_prompt, "user wrote this");
        assert_eq!(reopened.settings().theme, "dark");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn the_second_of_two_writes_on_the_same_base_is_refused() {
        let directory = scratch("two-writes");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let base = config.revision();
        config.write(base, prompted("first")).unwrap();
        assert_eq!(config.write(base, prompted("second")), Err(Refused::Stale));
        assert_eq!(Config::open_at(path).settings().system_prompt, "first");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_server_side_change_makes_a_client_base_stale() {
        let directory = scratch("server-change");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let base = config.revision();
        let mut server = config.settings().clone();
        server.enabled_providers.push("opencode".to_owned());
        config.replace(server).unwrap();
        assert_eq!(config.write(base, Settings::default()), Err(Refused::Stale));
        assert_eq!(
            Config::open_at(path).settings().enabled_providers,
            vec!["opencode".to_owned()]
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_broken_mcp_server_entry_is_dropped_and_the_rest_stay() {
        let directory = scratch("mcp-broken");
        let path = directory.join("settings.json");
        std::fs::write(
            &path,
            r#"{"version":1,"provider":"anthropic","model":"m","effort":"high","system_prompt":"",
                "font_scale":1.0,"theme":"system","permission_mode":"ask",
                "mcp_servers":[
                {"id":"docs","command":"node","args":["server.js"]},
                {"id":"Bad Id","command":"node"},
                {"id":"remote","transport":"http","url":"https://example.test/mcp"},
                {"id":"docs","command":"node"}
            ]}"#,
        )
        .unwrap();
        let servers = Config::open_at(path).settings().mcp_servers.clone();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].id, "docs");
        assert_eq!(servers[1].id, "remote");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn the_mcp_servers_survive_a_save_and_a_reload() {
        let directory = scratch("mcp-round-trip");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let mut settings = Settings::default();
        settings.mcp_servers.push(McpServerSpec {
            id: "docs".to_owned(),
            name: "Docs".to_owned(),
            transport: McpTransport::Stdio,
            command: "node".to_owned(),
            args: vec!["server.js".to_owned()],
            env: Vec::new(),
            url: String::new(),
            headers: Vec::new(),
            enabled: true,
            timeout_ms: 30_000,
            oauth: false,
        });
        config.replace(settings).unwrap();
        let reopened = Config::open_at(path).settings().mcp_servers.clone();
        assert_eq!(reopened.len(), 1);
        assert_eq!(reopened[0].args, vec!["server.js".to_owned()]);
        std::fs::remove_dir_all(directory).ok();
    }

    const OLD_SETTINGS: &str = r#"{"version":1,"provider":"anthropic","model":"m","effort":"high","system_prompt":"","font_scale":1.0,"theme":"system","permission_mode":"ask"}"#;

    #[test]
    fn the_power_shell_panel_preference_survives_settings_upgrades_and_restarts() {
        let directory = scratch("panel-preference");
        let path = directory.join("settings.json");
        std::fs::write(&path, OLD_SETTINGS).unwrap();
        let mut config = Config::open_at(path.clone());
        assert!(!config.settings().keep_powershell_collapsed);
        for enabled in [true, false] {
            let mut settings = config.settings().clone();
            settings.keep_powershell_collapsed = enabled;
            config.replace(settings).unwrap();
            config = Config::open_at(path.clone());
            assert_eq!(config.settings().keep_powershell_collapsed, enabled);
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_settings_file_without_a_trio_key_gains_the_defaults() {
        let directory = scratch("trio-upgrade");
        let path = directory.join("settings.json");
        std::fs::write(&path, OLD_SETTINGS).unwrap();
        let settings = Config::open_at(path).settings().clone();
        assert_eq!(settings.trio, TrioSettings::default());
        assert!(settings.trio.enabled);
        assert!(settings.trio.collections.gsd);
        assert_eq!(settings.trio.automation_level, "suggest");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_trio_object_without_collections_keeps_them_all_on() {
        let directory = scratch("trio-partial");
        let path = directory.join("settings.json");
        let text = format!(
            "{}, \"trio\": {{\"enabled\": false}}}}",
            OLD_SETTINGS.trim_end_matches('}')
        );
        std::fs::write(&path, text).unwrap();
        let settings = Config::open_at(path).settings().clone();
        assert!(!settings.trio.enabled);
        assert!(settings.trio.collections.superpowers);
        assert!(settings.trio.collections.gsd);
        assert!(settings.trio.collections.ponytail);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_trio_toggle_survives_a_save_and_a_reload() {
        let directory = scratch("trio-round-trip");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let mut settings = Settings::default();
        settings.trio.collections.ponytail = false;
        settings.trio.automation_level = "auto".to_owned();
        config.replace(settings).unwrap();
        let reopened = Config::open_at(path).settings().clone();
        assert!(!reopened.trio.collections.ponytail);
        assert!(reopened.trio.collections.superpowers);
        assert_eq!(reopened.trio.automation_level, "auto");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn the_assistant_tool_access_survives_a_save_and_rejects_unknown_values() {
        let directory = scratch("trio-tool-access");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let mut settings = Settings::default();
        settings.trio.agents.tool_access = "write".to_owned();
        config.replace(settings).unwrap();
        assert_eq!(
            Config::open_at(path.clone())
                .settings()
                .trio
                .agents
                .tool_access,
            "write"
        );
        let mut settings = Settings::default();
        settings.trio.agents.tool_access = "everything".to_owned();
        config.replace(settings).unwrap();
        assert_eq!(
            Config::open_at(path).settings().trio.agents.tool_access,
            "role"
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_unknown_trio_level_falls_back_to_suggest() {
        let directory = scratch("trio-level");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let mut settings = Settings::default();
        settings.trio.automation_level = "silent".to_owned();
        config.replace(settings).unwrap();
        assert_eq!(
            Config::open_at(path).settings().trio.automation_level,
            "suggest"
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn update_checks_are_on_for_new_and_older_settings_files() {
        assert!(Settings::default().auto_check_updates);
        let text = serde_json::to_string(&Settings::default()).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("auto_check_updates")
            .unwrap();
        let older: Settings = serde_json::from_value(value).unwrap();
        assert!(older.auto_check_updates);
    }

    #[test]
    fn compaction_settings_default_and_clamp() {
        let defaults = super::CompactionSettings::default();
        assert!(defaults.auto);
        assert_eq!(defaults.buffer_percent, 15);
        assert_eq!(defaults.keep_tokens, 15_000);
        let clamped = Settings {
            compaction: super::CompactionSettings {
                auto: false,
                buffer_percent: 250,
                keep_tokens: 10,
                preview_bytes: 0,
                protected_turns: 0,
                ..super::CompactionSettings::default()
            },
            ..Settings::default()
        }
        .sanitized();
        assert!(!clamped.compaction.auto);
        assert_eq!(clamped.compaction.preview_bytes, 2048);
        assert_eq!(clamped.compaction.protected_turns, 1);
        assert_eq!(clamped.compaction.buffer_percent, super::MAX_BUFFER_PERCENT);
        assert_eq!(clamped.compaction.keep_tokens, super::MIN_KEEP_TOKENS);
        let directory = scratch("compaction-settings");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        config
            .replace(Settings {
                compaction: super::CompactionSettings {
                    auto: true,
                    buffer_percent: 0,
                    keep_tokens: 9_000_000,
                    protected_turns: 90,
                    preview_bytes: 999_999,
                    filter_commands: false,
                    profile: super::CompressionProfile::Custom,
                    ..super::CompactionSettings::default()
                },
                ..Settings::default()
            })
            .unwrap();
        let loaded = Config::open_at(path).settings().compaction;
        assert_eq!(loaded.buffer_percent, super::MIN_BUFFER_PERCENT);
        assert_eq!(loaded.keep_tokens, super::MAX_KEEP_TOKENS);
        assert_eq!(loaded.preview_bytes, 131_072);
        assert_eq!(loaded.protected_turns, 32);
        assert!(!loaded.filter_commands);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn missing_compaction_settings_load_defaults() {
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value.as_object_mut().unwrap().remove("compaction").unwrap();
        let older: Settings = serde_json::from_value(value).unwrap();
        assert_eq!(older.compaction, super::CompactionSettings::default());
    }

    #[test]
    fn a_compact_token_budget_is_saved_and_clamped() {
        let directory = scratch("compact-tokens");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        config
            .replace(Settings {
                compact_tokens: Some(120_000),
                ..Settings::default()
            })
            .unwrap();
        assert_eq!(
            Config::open_at(path.clone()).settings().compact_tokens,
            Some(120_000)
        );
        config
            .replace(Settings {
                compact_tokens: Some(1),
                ..Settings::default()
            })
            .unwrap();
        assert_eq!(
            Config::open_at(path).settings().compact_tokens,
            Some(super::MIN_COMPACT_TOKENS)
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn turning_update_checks_off_survives_a_save_and_a_reload() {
        let directory = scratch("update-checks");
        let path = directory.join("settings.json");
        let mut config = Config::open_at(path.clone());
        let settings = Settings {
            auto_check_updates: false,
            ..Settings::default()
        };
        config.replace(settings).unwrap();
        assert!(!Config::open_at(path).settings().auto_check_updates);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn unknown_sandbox_modes_are_turned_off_and_hosts_are_normalized() {
        let settings = Settings {
            sandbox: "unrestricted".to_owned(),
            egress: super::EgressSettings {
                block_private: true,
                allow_hosts: vec![
                    " API.Example.org ".to_owned(),
                    "bad host".to_owned(),
                    "*.internal".to_owned(),
                ],
            },
            idle_warming: super::IdleWarmingSettings {
                enabled: true,
                interval_minutes: 0,
            },
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.sandbox, "off");
        assert_eq!(
            settings.egress.allow_hosts,
            vec!["api.example.org".to_owned(), "*.internal".to_owned()]
        );
        assert_eq!(settings.idle_warming.interval_minutes, 1);
    }

    #[test]
    fn automations_with_missing_fields_are_dropped_and_valid_ones_survive() {
        let valid = super::AutomationSettings {
            id: "0-abc".to_owned(),
            prompt: "Run the tests".to_owned(),
            minutes: 30,
            recurring: true,
            paused: false,
            due: 10,
            project: None,
            last_sent: None,
            watch: None,
        };
        let bad = super::AutomationSettings {
            id: "bad id".to_owned(),
            ..valid.clone()
        };
        let settings = Settings {
            automations: vec![bad, valid.clone()],
            enterprise: super::EnterpriseSettings {
                sso_required: true,
                sso_issuer: "  https://id.example.org  ".to_owned(),
                sso_client_id: " app ".to_owned(),
                sso_scopes: "openid  email".to_owned(),
            },
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.automations, vec![valid]);
        assert_eq!(settings.enterprise.sso_issuer, "https://id.example.org");
        assert_eq!(settings.enterprise.sso_client_id, "app");
        assert_eq!(settings.enterprise.sso_scopes, "openid email");
    }

    #[test]
    fn a_project_with_its_own_rules_replaces_the_model_and_permissions() {
        let rules = super::ProjectRules {
            provider: "openai".to_owned(),
            model: "small".to_owned(),
            effort: "low".to_owned(),
            permission_mode: "deny".to_owned(),
        };
        let settings = Settings {
            projects: vec![super::ProjectEntry {
                id: "a".to_owned(),
                name: "A".to_owned(),
                path: "C:/a".to_owned(),
            }],
            project_rules: [("a", rules.clone()), ("gone", rules)]
                .map(|(id, rules)| (id.to_owned(), rules))
                .into(),
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.project_rules.len(), 1);
        let inside = settings.clone().for_project(Some("a"));
        assert_eq!(
            (inside.model.as_str(), inside.permission_mode.as_str()),
            ("small", "deny")
        );
        assert_eq!(settings.clone().for_project(Some("b")), settings);
        assert_eq!(settings.clone().for_project(None), settings);
    }

    #[test]
    fn phone_and_saver_settings_are_cleaned_up() {
        let settings = Settings {
            phone: super::PhoneSettings {
                enabled: true,
                server: "ftp://example.org".to_owned(),
                topic: " my topic/1 ".to_owned(),
            },
            saver: super::SaverSettings {
                model: "no-provider".to_owned(),
                ..super::SaverSettings::default()
            },
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.phone.server, super::PHONE_SERVER);
        assert_eq!(settings.phone.topic, "mytopic1");
        assert_eq!(settings.saver.model, "");
    }

    #[test]
    fn new_security_defaults_are_conservative() {
        let settings = Settings::default();
        assert_eq!(settings.sandbox, "off");
        assert!(settings.secret_scanning);
        assert!(!settings.audit_log);
        assert!(!settings.zero_data_retention);
        assert!(!settings.idle_warming.enabled);
        assert!(!settings.auto_format);
    }
}
