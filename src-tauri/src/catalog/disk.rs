use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
pub const MAX_AGE_SECONDS: u64 = 7 * 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredModel {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    saved_at: u64,
    models: Vec<StoredModel>,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    entries: BTreeMap<String, Entry>,
}

pub struct DiskCache {
    path: PathBuf,
    lock: Mutex<()>,
}

impl DiskCache {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    pub fn in_app_data() -> Self {
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        Self::new(base.join("BarryHarness").join("catalog-cache.json"))
    }

    pub fn load(&self, key: &str, now: u64) -> Option<Vec<StoredModel>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut file = read(&self.path)?;
        let entry = file.entries.remove(key)?;
        is_recent(entry.saved_at, now).then_some(entry.models)
    }

    pub fn save(&self, key: &str, models: Vec<StoredModel>, now: u64) {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut file = read(&self.path).unwrap_or_else(|| CacheFile {
            version: VERSION,
            entries: BTreeMap::new(),
        });
        file.entries
            .retain(|_, entry| is_recent(entry.saved_at, now));
        file.entries.insert(
            key.to_owned(),
            Entry {
                saved_at: now,
                models,
            },
        );
        if let Err(error) = write(&self.path, &file) {
            tracing::warn!(%error, "the model list cache could not be written");
        }
    }
}

fn is_recent(saved_at: u64, now: u64) -> bool {
    now.saturating_sub(saved_at) <= MAX_AGE_SECONDS
}

fn read(path: &Path) -> Option<CacheFile> {
    let text = fs::read_to_string(path).ok()?;
    match serde_json::from_str::<CacheFile>(&text) {
        Ok(file) if file.version == VERSION => Some(file),
        Ok(_) | Err(_) => {
            tracing::debug!("the model list cache is from another version or unreadable");
            None
        }
    }
}

fn write(path: &Path, file: &CacheFile) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    let text = serde_json::to_string(file).map_err(std::io::Error::other)?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, text)?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{DiskCache, MAX_AGE_SECONDS, StoredModel};

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("barry-catalog-cache-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        directory.join("catalog-cache.json")
    }

    fn stored(id: &str) -> StoredModel {
        StoredModel {
            id: id.to_owned(),
            label: id.to_uppercase(),
            efforts: vec!["none".to_owned(), "high".to_owned()],
            context_window: Some(200_000),
            max_output: Some(64_000),
        }
    }

    #[test]
    fn a_saved_list_is_read_back_by_its_key_only() {
        let path = scratch("round-trip");
        let cache = DiskCache::new(path.clone());
        cache.save("anthropic:aaaa", vec![stored("claude-a")], 1_000);
        cache.save("openai:bbbb", vec![stored("gpt-b")], 1_000);
        assert_eq!(
            cache.load("anthropic:aaaa", 1_100),
            Some(vec![stored("claude-a")])
        );
        assert_eq!(cache.load("anthropic:cccc", 1_100), None);
        let reopened = DiskCache::new(path.clone());
        assert_eq!(
            reopened.load("openai:bbbb", 1_100),
            Some(vec![stored("gpt-b")])
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"version\":1"));
        assert!(!text.contains("token"));
    }

    #[test]
    fn a_list_older_than_a_week_is_not_used_and_is_pruned() {
        let path = scratch("age");
        let cache = DiskCache::new(path.clone());
        cache.save("gemini:aaaa", vec![stored("gemini-x")], 1_000);
        assert!(cache.load("gemini:aaaa", 1_000 + MAX_AGE_SECONDS).is_some());
        assert!(
            cache
                .load("gemini:aaaa", 1_000 + MAX_AGE_SECONDS + 1)
                .is_none()
        );
        cache.save(
            "openai:bbbb",
            vec![stored("gpt-b")],
            1_000 + MAX_AGE_SECONDS + 1,
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("gemini:aaaa"));
    }

    #[test]
    fn a_broken_or_foreign_file_is_ignored_and_replaced() {
        let path = scratch("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let cache = DiskCache::new(path.clone());
        assert_eq!(cache.load("anthropic:aaaa", 1), None);
        std::fs::write(&path, r#"{"version":99,"entries":{}}"#).unwrap();
        assert_eq!(cache.load("anthropic:aaaa", 1), None);
        cache.save("anthropic:aaaa", vec![stored("claude-a")], 1);
        assert_eq!(
            cache.load("anthropic:aaaa", 2),
            Some(vec![stored("claude-a")])
        );
    }
}
