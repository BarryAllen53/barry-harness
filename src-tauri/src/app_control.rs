use bh_config::Settings;
use bh_types::ErrorCode;
use futures_util::future::BoxFuture;
use tauri::{AppHandle, Emitter, Manager};

use crate::{account, catalog, commands::AppState, extensions};

const SETTINGS_CHANGED: &str = "settings-changed";
const SAVE_ATTEMPTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    pub provider: String,
    pub id: String,
    pub label: String,
}

#[derive(Debug)]
pub enum SaveError {
    Stale,
    Failed(String),
}

pub trait AppControl: Send + Sync {
    fn revision(&self) -> u64;
    fn settings(&self) -> Result<Settings, String>;
    fn save(&self, base: u64, settings: Settings) -> Result<Settings, SaveError>;
    fn models(&self) -> BoxFuture<'_, Result<Vec<ModelChoice>, String>>;
    fn extensions_changed(&self);
    fn provider_changed(&self, id: &str, erased_key: Option<&str>) -> Result<(), String>;
}

pub struct Saved {
    pub before: Settings,
    pub after: Settings,
}

pub fn change(
    app: &dyn AppControl,
    edit: impl Fn(&mut Settings) -> Result<(), String>,
) -> Result<Saved, String> {
    for _ in 0..SAVE_ATTEMPTS {
        let base = app.revision();
        let before = app.settings()?;
        let mut next = before.clone();
        edit(&mut next)?;
        match app.save(base, next) {
            Ok(after) => {
                return Ok(Saved { before, after });
            }
            Err(SaveError::Stale) => {}
            Err(SaveError::Failed(message)) => return Err(message),
        }
    }
    Err("The settings kept changing while this was being saved. Try again.".to_owned())
}

pub struct Desktop(pub AppHandle);

impl AppControl for Desktop {
    fn revision(&self) -> u64 {
        self.0.state::<AppState>().settings_revision()
    }

    fn settings(&self) -> Result<Settings, String> {
        self.0
            .state::<AppState>()
            .readable_settings()
            .map_err(|error| error.message)
    }

    fn save(&self, base: u64, settings: Settings) -> Result<Settings, SaveError> {
        let state = self.0.state::<AppState>();
        let saved =
            account::save_settings(&self.0, &state, settings, Some(base)).map_err(|error| {
                if error.code == ErrorCode::StoreBusy {
                    SaveError::Stale
                } else {
                    SaveError::Failed(error.message)
                }
            })?;
        if let Err(error) = self.0.emit(SETTINGS_CHANGED, ()) {
            tracing::warn!(%error, "the settings change could not be announced");
        }
        Ok(saved)
    }

    fn models(&self) -> BoxFuture<'_, Result<Vec<ModelChoice>, String>> {
        Box::pin(async {
            let state = self.0.state::<AppState>();
            let models = catalog::collect(&self.0, &state)
                .await
                .map_err(|error| error.message)?;
            Ok(models
                .into_iter()
                .map(|model| ModelChoice {
                    provider: model.provider,
                    id: model.id,
                    label: model.label,
                })
                .collect())
        })
    }

    fn extensions_changed(&self) {
        extensions::notify_changes(&self.0);
    }

    fn provider_changed(&self, id: &str, erased_key: Option<&str>) -> Result<(), String> {
        let state = self.0.state::<AppState>();
        if let Some(key) = erased_key {
            state.store().delete_compat(key).map_err(|error| {
                format!("The provider was removed, but its key could not be erased: {error}")
            })?;
        }
        state.catalog().invalidate(id);
        Ok(())
    }
}

#[cfg(test)]
pub mod testing {
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    };

    use super::{AppControl, BoxFuture, ModelChoice, SaveError, Settings};

    #[derive(Default)]
    pub struct Memory {
        pub settings: Mutex<Settings>,
        pub revision: AtomicU64,
        pub conflicts: AtomicUsize,
        pub announced: AtomicUsize,
    }

    impl AppControl for Memory {
        fn revision(&self) -> u64 {
            self.revision.load(Ordering::SeqCst)
        }

        fn settings(&self) -> Result<Settings, String> {
            Ok(self.settings.lock().unwrap().clone())
        }

        fn save(&self, base: u64, settings: Settings) -> Result<Settings, SaveError> {
            if self.conflicts.load(Ordering::SeqCst) > 0 {
                self.conflicts.fetch_sub(1, Ordering::SeqCst);
                self.settings.lock().unwrap().humanizer = false;
                self.revision.fetch_add(1, Ordering::SeqCst);
            }
            if base != self.revision() {
                return Err(SaveError::Stale);
            }
            let next = settings.sanitized();
            *self.settings.lock().unwrap() = next.clone();
            self.revision.fetch_add(1, Ordering::SeqCst);
            Ok(next)
        }

        fn models(&self) -> BoxFuture<'_, Result<Vec<ModelChoice>, String>> {
            Box::pin(async { Ok(models()) })
        }

        fn extensions_changed(&self) {
            self.announced.fetch_add(1, Ordering::SeqCst);
        }

        fn provider_changed(&self, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
    }

    pub fn models() -> Vec<ModelChoice> {
        [
            ("anthropic", "claude-opus-5-6", "Claude Opus 5.6"),
            ("anthropic", "claude-haiku-5-5", "Claude Haiku 5.5"),
            ("openai", "gpt-5", "GPT-5"),
            ("openai", "gpt-5-mini", "GPT-5 mini"),
            ("gemini", "shared", "Shared"),
            ("openai", "shared", "Shared"),
        ]
        .into_iter()
        .map(|(provider, id, label)| ModelChoice {
            provider: provider.to_owned(),
            id: id.to_owned(),
            label: label.to_owned(),
        })
        .collect()
    }
}
