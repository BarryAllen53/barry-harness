use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use bh_types::ProviderSpec;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

pub const VERSION: u32 = 1;
pub const MIN_FONT_SCALE: f32 = 0.8;
pub const MAX_FONT_SCALE: f32 = 1.6;

const DEFAULT_PROVIDER: &str = "anthropic";
const BUILT_IN_PROVIDERS: [&str; 4] = ["anthropic", "openai", "gemini", "antigravity"];
const MAX_PROVIDER_ID_LEN: usize = 40;
const MAX_CUSTOM_PROVIDERS: usize = 64;
const MAX_ENABLED_PROVIDERS: usize = 128;
pub const SHELLS: [&str; 5] = ["auto", "powershell", "pwsh", "cmd", "bash"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub system_prompt: String,
    pub font_scale: f32,
    pub theme: String,
    pub permission_mode: String,
    #[serde(default = "default_shell")]
    pub shell: String,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub active_project: Option<String>,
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
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            provider: DEFAULT_PROVIDER.to_owned(),
            model: "claude-opus-5-5".to_owned(),
            effort: "high".to_owned(),
            system_prompt: String::new(),
            font_scale: 1.0,
            theme: "system".to_owned(),
            permission_mode: "ask".to_owned(),
            shell: default_shell(),
            auto_update: false,
            projects: Vec::new(),
            active_project: None,
            custom_providers: Vec::new(),
            enabled_providers: Vec::new(),
            disabled_providers: Vec::new(),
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
        self.custom_providers = sanitized_custom_providers(self.custom_providers);
        self.enabled_providers = sanitized_enabled_providers(self.enabled_providers);
        self.disabled_providers = sanitized_enabled_providers(self.disabled_providers);
        if !self.defines_provider(&self.provider) {
            tracing::warn!("the selected provider is not defined, falling back to the default");
            DEFAULT_PROVIDER.clone_into(&mut self.provider);
        }
        self
    }

    fn defines_provider(&self, id: &str) -> bool {
        BUILT_IN_PROVIDERS.contains(&id)
            || self.custom_providers.iter().any(|spec| spec.id == id)
            || self.enabled_providers.iter().any(|enabled| enabled == id)
    }
}

fn default_shell() -> String {
    "auto".to_owned()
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

fn sanitized_enabled_providers(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for (index, id) in ids.into_iter().enumerate() {
        if !is_provider_id(&id) {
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

pub fn load() -> Settings {
    load_from(&settings_path())
}

pub fn save(settings: &Settings) -> Result<(), String> {
    save_to(&settings_path(), settings)
}

fn load_from(path: &Path) -> Settings {
    let Ok(text) = fs::read_to_string(path) else {
        return Settings::default();
    };
    match serde_json::from_str::<Settings>(&text) {
        Ok(settings) => settings.sanitized(),
        Err(error) => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let kept = path.with_extension(format!("unreadable-{stamp}.json"));
            match fs::rename(path, &kept) {
                Ok(()) => tracing::warn!(
                    category = ?error.classify(),
                    kept = %kept.display(),
                    "the settings file could not be read and was set aside"
                ),
                Err(rename) => tracing::warn!(
                    category = ?error.classify(),
                    %rename,
                    "the settings file could not be read or set aside"
                ),
            }
            Settings::default()
        }
    }
}

fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    let settings = settings.clone().sanitized();
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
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
    use std::path::PathBuf;

    use super::{ProjectEntry, Settings, load_from, save_to};

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("bh-config-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn an_unreadable_settings_file_is_kept_aside_instead_of_overwritten() {
        let directory = scratch("unreadable");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ \"projects\": [ broken").unwrap();
        assert_eq!(load_from(&path), Settings::default());
        let mut settings = Settings::default();
        settings.projects.push(ProjectEntry {
            id: "p".to_owned(),
            name: "p".to_owned(),
            path: "p".to_owned(),
        });
        save_to(&path, &settings).unwrap();
        let kept: Vec<String> = std::fs::read_dir(&directory)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|candidate| candidate != &path)
            .map(|candidate| std::fs::read_to_string(candidate).unwrap())
            .collect();
        assert_eq!(kept, vec!["{ \"projects\": [ broken".to_owned()]);
        std::fs::remove_dir_all(directory).ok();
    }
}
