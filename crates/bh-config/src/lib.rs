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

#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub settings: Settings,
    pub unread: bool,
}

#[derive(Debug, PartialEq)]
pub enum SaveError {
    Failed(String),
    Reloaded(Box<Settings>),
}

pub fn load() -> Loaded {
    load_from(&settings_path())
}

pub fn save(settings: &Settings, unread: bool) -> Result<(), SaveError> {
    save_to(&settings_path(), settings, unread)
}

enum Stored {
    Missing,
    Readable(Box<Settings>),
    Unreadable(Option<Vec<u8>>),
}

fn stored(path: &Path) -> Stored {
    match fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stored::Missing,
        Err(_) => Stored::Unreadable(None),
        Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
            Ok(settings) => Stored::Readable(Box::new(settings)),
            Err(_) => Stored::Unreadable(Some(bytes)),
        },
    }
}

fn set_aside(path: &Path, bytes: Option<&[u8]>) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let kept = path.with_extension(format!("unreadable-{stamp}.json"));
    if fs::rename(path, &kept).is_ok() {
        return Ok(kept);
    }
    let bytes = bytes.ok_or_else(|| format!("{} cannot be read or set aside", path.display()))?;
    fs::write(&kept, bytes)
        .map_err(|error| format!("cannot keep a copy of {}: {error}", path.display()))?;
    Ok(kept)
}

fn load_from(path: &Path) -> Loaded {
    let settings = match stored(path) {
        Stored::Missing => Settings::default(),
        Stored::Readable(settings) => settings.sanitized(),
        Stored::Unreadable(bytes) => match set_aside(path, bytes.as_deref()) {
            Ok(kept) => {
                tracing::warn!(
                    kept = %kept.display(),
                    "the settings file could not be read and was set aside"
                );
                Settings::default()
            }
            Err(reason) => {
                tracing::warn!(
                    %reason,
                    "the settings file could not be read; it will not be replaced"
                );
                return Loaded {
                    settings: Settings::default(),
                    unread: true,
                };
            }
        },
    };
    Loaded {
        settings,
        unread: false,
    }
}

fn save_to(path: &Path, settings: &Settings, unread: bool) -> Result<(), SaveError> {
    if unread {
        let loaded = load_from(path);
        if loaded.unread {
            return Err(SaveError::Failed(format!(
                "{} still cannot be read, so it is not replaced",
                path.display()
            )));
        }
        return Err(SaveError::Reloaded(Box::new(loaded.settings)));
    }
    write_to(path, settings).map_err(SaveError::Failed)
}

fn write_to(path: &Path, settings: &Settings) -> Result<(), String> {
    let settings = settings.clone().sanitized();
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)
            .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    }
    if let Stored::Unreadable(bytes) = stored(path) {
        set_aside(path, bytes.as_deref())?;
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

    use super::{Loaded, ProjectEntry, SaveError, Settings, load_from, save_to};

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

    #[test]
    fn a_settings_file_that_is_not_utf8_is_kept_byte_for_byte() {
        let directory = scratch("utf16");
        let path = directory.join("settings.json");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "{\"provider\":\"openai\"}".encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(load_from(&path).settings, Settings::default());
        save_to(&path, &Settings::default(), false).unwrap();
        assert_eq!(kept_copies(&directory, &path), vec![bytes]);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn saving_over_an_unreadable_file_keeps_it_first() {
        let directory = scratch("save-over");
        let path = directory.join("settings.json");
        std::fs::write(&path, b"\xC3\x28 not utf8").unwrap();
        save_to(&path, &Settings::default(), false).unwrap();
        assert_eq!(load_from(&path).settings, Settings::default());
        assert_eq!(
            kept_copies(&directory, &path),
            vec![b"\xC3\x28 not utf8".to_vec()]
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_that_cannot_be_set_aside_is_not_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = scratch("locked");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ broken").unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let loaded = load_from(&path);
        assert!(loaded.unread);
        assert!(save_to(&path, &Settings::default(), loaded.unread).is_err());
        assert!(save_to(&path, &Settings::default(), false).is_err());
        drop(lock);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ broken");
        assert_eq!(kept_copies(&directory, &path), Vec::<Vec<u8>>::new());
        std::fs::remove_dir_all(directory).ok();
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cannot_be_renamed_is_copied_aside() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = scratch("copied");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ broken").unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert_eq!(load_from(&path).settings, Settings::default());
        drop(lock);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ broken");
        assert_eq!(kept_copies(&directory, &path), vec![b"{ broken".to_vec()]);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_unreadable_settings_file_is_kept_aside_instead_of_overwritten() {
        let directory = scratch("unreadable");
        let path = directory.join("settings.json");
        std::fs::write(&path, "{ \"projects\": [ broken").unwrap();
        assert_eq!(load_from(&path).settings, Settings::default());
        let mut settings = Settings::default();
        settings.projects.push(ProjectEntry {
            id: "p".to_owned(),
            name: "p".to_owned(),
            path: "p".to_owned(),
        });
        save_to(&path, &settings, false).unwrap();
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

    #[cfg(windows)]
    #[test]
    fn a_valid_file_locked_at_startup_is_reloaded_instead_of_overwritten() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = scratch("locked-valid");
        let path = directory.join("settings.json");
        let written = Settings {
            system_prompt: "user wrote this".to_owned(),
            ..Settings::default()
        };
        save_to(&path, &written, false).unwrap();
        let original = std::fs::read(&path).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let loaded = load_from(&path);
        assert_eq!(
            loaded,
            Loaded {
                settings: Settings::default(),
                unread: true,
            }
        );
        assert!(matches!(
            save_to(&path, &Settings::default(), loaded.unread),
            Err(SaveError::Failed(_))
        ));
        drop(lock);
        assert_eq!(
            save_to(&path, &Settings::default(), loaded.unread),
            Err(SaveError::Reloaded(Box::new(written.clone())))
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(load_from(&path).settings, written);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn a_settings_file_with_the_old_fallback_models_field_still_loads() {
        let directory = scratch("fallback-models");
        let path = directory.join("settings.json");
        let provider = |id: &str, models: serde_json::Value| {
            serde_json::json!({
                "id": id,
                "name": id,
                "group": "custom",
                "base_url": "https://api.example.com/v1",
                "protocol": "openai_chat",
                "auth": { "kind": "bearer" },
                "models": models,
                "fallback_models": ["typed-model"],
                "credential_key": id
            })
        };
        let file = serde_json::json!({
            "version": 1,
            "provider": "anthropic",
            "model": "claude-opus-5-5",
            "effort": "high",
            "system_prompt": "",
            "font_scale": 1.0,
            "theme": "system",
            "permission_mode": "ask",
            "custom_providers": [
                provider("typed", serde_json::json!({ "kind": "static" })),
                provider("listed", serde_json::json!({
                    "kind": "live", "path": "/models", "list_key": "data", "id_key": "id"
                }))
            ]
        });
        std::fs::write(&path, file.to_string()).unwrap();
        let loaded = load_from(&path);
        assert!(!loaded.unread);
        let ids: Vec<(&str, &[String])> = loaded
            .settings
            .custom_providers
            .iter()
            .map(|spec| (spec.id.as_str(), spec.static_models.as_slice()))
            .collect();
        let typed = ["typed-model".to_owned()];
        assert_eq!(ids, [("typed", &typed[..]), ("listed", &typed[..])]);
        save_to(&path, &loaded.settings, false).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("\"static_models\""));
        assert!(!saved.contains("fallback_models"));
        assert_eq!(load_from(&path).settings, loaded.settings);
        std::fs::remove_dir_all(directory).ok();
    }
}
