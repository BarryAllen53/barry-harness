use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

use super::{
    ModelInfo,
    disk::{DiskCache, StoredModel},
};

const FRESH_FOR: Duration = Duration::from_secs(600);
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(60);
const LIST_DEADLINE: Duration = Duration::from_secs(30);
const EMPTY_ACCOUNT: &str = "This account has no models it can use right now.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListState {
    Ok,
    Stale,
    NeedsLogin,
    Error,
    Loading,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider: String,
    pub state: ListState,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NeedsLogin(String),
    Failed(String),
}

pub struct Listing {
    pub models: Vec<ModelInfo>,
    pub account: Option<String>,
    pub notice: Option<String>,
}

impl Listing {
    pub fn of(models: Vec<ModelInfo>) -> Self {
        Self {
            models,
            account: None,
            notice: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub provider: String,
    pub account: Option<String>,
}

impl Target {
    fn disk_key(&self) -> Option<String> {
        self.account
            .as_ref()
            .map(|account| format!("{}:{account}", self.provider))
    }
}

pub struct View {
    pub models: Vec<ModelInfo>,
    pub status: ProviderStatus,
    pub due: bool,
}

impl View {
    pub fn is_loading(&self) -> bool {
        self.status.state == ListState::Loading
    }
}

struct Slot {
    account: Option<String>,
    models: Vec<ModelInfo>,
    fetched_at: Option<Instant>,
    failed_at: Option<Instant>,
    state: ListState,
    message: Option<String>,
}

impl Slot {
    fn due(&self) -> bool {
        self.fetched_at.is_none_or(|at| at.elapsed() >= FRESH_FOR)
            && self
                .failed_at
                .is_none_or(|at| at.elapsed() >= RETRY_AFTER_FAILURE)
    }
}

pub struct Registry {
    disk: DiskCache,
    slots: Mutex<HashMap<String, Slot>>,
    flights: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn stored(model: &ModelInfo) -> StoredModel {
    StoredModel {
        id: model.id.clone(),
        label: model.label.clone(),
        efforts: model.efforts.clone(),
        context_window: model.context_window,
        max_output: model.max_output,
    }
}

impl Registry {
    pub fn new(disk: DiskCache) -> Self {
        Self {
            disk,
            slots: Mutex::new(HashMap::new()),
            flights: Mutex::new(HashMap::new()),
        }
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seed(&self, target: &Target) -> Slot {
        let models: Vec<ModelInfo> = target
            .disk_key()
            .and_then(|key| self.disk.load(&key, unix_now()))
            .map_or_default(|stored| {
                stored
                    .into_iter()
                    .map(|model| super::restored_model(&target.provider, model))
                    .collect()
            });
        let state = if models.is_empty() {
            ListState::Loading
        } else {
            ListState::Stale
        };
        Slot {
            account: target.account.clone(),
            models,
            fetched_at: None,
            failed_at: None,
            state,
            message: None,
        }
    }

    fn with_slot<R>(&self, target: &Target, read: impl FnOnce(&Slot) -> R) -> R {
        let mut slots = self.slots();
        let slot = slots
            .entry(target.provider.clone())
            .or_insert_with(|| self.seed(target));
        if slot.account != target.account {
            *slot = self.seed(target);
        }
        read(slot)
    }

    pub fn view(&self, target: &Target) -> View {
        self.with_slot(target, |slot| {
            let stale = slot.state != ListState::Ok;
            View {
                models: slot
                    .models
                    .iter()
                    .cloned()
                    .map(|mut model| {
                        model.stale = stale;
                        model
                    })
                    .collect(),
                status: ProviderStatus {
                    provider: target.provider.clone(),
                    state: slot.state,
                    message: slot.message.clone(),
                },
                due: slot.due(),
            }
        })
    }

    pub async fn refresh(
        &self,
        target: &Target,
        fetch: impl Future<Output = Result<Listing, Failure>>,
    ) {
        let flight = Arc::clone(
            self.flights
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(target.provider.clone())
                .or_default(),
        );
        let _flight = flight.lock().await;
        if !self.with_slot(target, Slot::due) {
            return;
        }
        let outcome = tokio::time::timeout(LIST_DEADLINE, fetch)
            .await
            .unwrap_or_else(|_| {
                Err(Failure::Failed(
                    "The model list took too long to arrive.".to_owned(),
                ))
            });
        self.settle(target, outcome);
    }

    fn settle(&self, target: &Target, outcome: Result<Listing, Failure>) {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&target.provider) else {
            return;
        };
        if slot.account != target.account {
            return;
        }
        match outcome {
            Ok(listing) => {
                if listing.account == target.account
                    && let Some(key) = target.disk_key()
                {
                    self.disk.save(
                        &key,
                        listing.models.iter().map(stored).collect(),
                        unix_now(),
                    );
                }
                let empty = listing.models.is_empty();
                slot.models = listing.models;
                slot.fetched_at = Some(Instant::now());
                slot.failed_at = None;
                if empty {
                    tracing::warn!(provider = %target.provider, "the account lists no models");
                    slot.state = ListState::Error;
                    slot.message = Some(EMPTY_ACCOUNT.to_owned());
                } else {
                    slot.state = ListState::Ok;
                    slot.message = listing.notice;
                }
            }
            Err(failure) => {
                slot.failed_at = Some(Instant::now());
                let (state, message) = match failure {
                    Failure::NeedsLogin(message) => (ListState::NeedsLogin, message),
                    Failure::Failed(message) if slot.models.is_empty() => {
                        (ListState::Error, message)
                    }
                    Failure::Failed(message) => (ListState::Stale, message),
                };
                tracing::warn!(provider = %target.provider, ?state, "the model list is not current");
                slot.state = state;
                slot.message = Some(message);
            }
        }
    }

    pub fn expire(&self, provider: Option<&str>) {
        for (key, slot) in self.slots().iter_mut() {
            if provider.is_none_or(|provider| provider == key) {
                slot.fetched_at = None;
                slot.failed_at = None;
            }
        }
    }

    pub fn invalidate(&self, provider: &str) {
        self.slots().remove(provider);
    }

    pub fn output_limit(&self, provider: &str, model: &str) -> Option<u32> {
        self.slots()
            .get(provider)?
            .models
            .iter()
            .find(|listed| listed.id == model)?
            .max_output
    }
}

#[cfg(test)]
mod tests {
    use super::{Failure, ListState, Listing, Registry, Target};
    use crate::catalog::{ModelInfo, built_in_model, disk::DiskCache, scratch::Scratch};

    fn listing(account: &str, models: Vec<ModelInfo>) -> Listing {
        Listing {
            models,
            account: Some(account.to_owned()),
            notice: None,
        }
    }

    fn target(account: &str) -> Target {
        Target {
            provider: "anthropic".to_owned(),
            account: Some(account.to_owned()),
        }
    }

    fn listed(id: &str, max_output: Option<u32>) -> ModelInfo {
        built_in_model(
            "anthropic",
            crate::catalog::Listed {
                id: id.to_owned(),
                label: Some(format!("{id} label")),
                context_window: Some(200_000),
                max_output,
                efforts: None,
            },
        )
    }

    #[tokio::test]
    async fn nothing_in_hand_is_loading_and_a_failure_shows_an_empty_error() {
        let scratch = Scratch::new("registry-empty");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let first = registry.view(&target("account-a"));
        assert_eq!(first.status.state, ListState::Loading);
        assert!(first.is_loading());
        assert!(first.due);
        registry
            .refresh(&target("account-a"), async {
                Err(Failure::Failed(
                    "Anthropic could not list models right now (status 503).".to_owned(),
                ))
            })
            .await;
        let failed = registry.view(&target("account-a"));
        assert_eq!(failed.status.state, ListState::Error);
        assert_eq!(failed.models, Vec::<ModelInfo>::new());
        assert!(!failed.due);
        assert!(
            failed
                .status
                .message
                .as_deref()
                .is_some_and(|message| message.contains("503"))
        );
    }

    #[tokio::test]
    async fn a_listed_account_is_saved_and_shown_stale_after_a_restart_and_a_failure() {
        let scratch = Scratch::new("registry-restart");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        registry
            .refresh(&target("account-a"), async {
                Ok(listing(
                    "account-a",
                    vec![listed("claude-opus-5-5", Some(128_000))],
                ))
            })
            .await;
        let fresh = registry.view(&target("account-a"));
        assert_eq!(fresh.status.state, ListState::Ok);
        assert!(!fresh.due);
        assert!(fresh.models.iter().all(|model| !model.stale));
        assert_eq!(
            registry.output_limit("anthropic", "claude-opus-5-5"),
            Some(128_000)
        );

        let restarted = Registry::new(DiskCache::new(path));
        let seeded = restarted.view(&target("account-a"));
        assert_eq!(seeded.status.state, ListState::Stale);
        assert!(seeded.due);
        assert_eq!(seeded.models.len(), 1);
        assert!(seeded.models[0].stale);
        assert_eq!(seeded.models[0].label, "claude-opus-5-5 label");
        assert_eq!(seeded.models[0].provider_name, "Anthropic");
        restarted
            .refresh(&target("account-a"), async {
                Err(Failure::Failed(
                    "Anthropic could not be reached to list models.".to_owned(),
                ))
            })
            .await;
        let offline = restarted.view(&target("account-a"));
        assert_eq!(offline.status.state, ListState::Stale);
        assert!(offline.models[0].stale);
        assert!(offline.status.message.is_some());

        let other_account = restarted.view(&target("account-b"));
        assert_eq!(other_account.status.state, ListState::Loading);
        assert_eq!(other_account.models, Vec::<ModelInfo>::new());
    }

    #[tokio::test]
    async fn a_refused_sign_in_needs_a_login_even_with_a_saved_list() {
        let scratch = Scratch::new("registry-login");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        registry
            .refresh(&target("account-a"), async {
                Ok(listing("account-a", vec![listed("claude-opus-5-5", None)]))
            })
            .await;
        registry.expire(Some("anthropic"));
        assert!(registry.view(&target("account-a")).due);
        registry
            .refresh(&target("account-a"), async {
                Err(Failure::NeedsLogin("Sign in again.".to_owned()))
            })
            .await;
        let view = registry.view(&target("account-a"));
        assert_eq!(view.status.state, ListState::NeedsLogin);
        assert_eq!(view.status.message.as_deref(), Some("Sign in again."));
        assert!(view.models.iter().all(|model| model.stale));
    }

    #[tokio::test]
    async fn a_list_that_is_current_is_not_fetched_again() {
        let scratch = Scratch::new("registry-current");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        registry
            .refresh(&target("account-a"), async {
                Ok(listing("account-a", vec![listed("claude-a", None)]))
            })
            .await;
        registry
            .refresh(&target("account-a"), async {
                panic!("a current list is not fetched again")
            })
            .await;
        assert_eq!(registry.view(&target("account-a")).models[0].id, "claude-a");
    }

    #[tokio::test]
    async fn a_list_without_an_account_is_kept_in_memory_only() {
        let scratch = Scratch::new("registry-memory");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        let compatible = Target {
            provider: "openrouter".to_owned(),
            account: None,
        };
        registry
            .refresh(&compatible, async {
                Ok(Listing::of(vec![listed("model-a", None)]))
            })
            .await;
        assert_eq!(registry.view(&compatible).status.state, ListState::Ok);
        assert!(!path.exists());
        registry.invalidate("openrouter");
        assert_eq!(registry.view(&compatible).status.state, ListState::Loading);
        assert_eq!(registry.output_limit("openrouter", "model-a"), None);
    }

    #[tokio::test]
    async fn an_account_that_lists_nothing_shows_no_models_and_says_why() {
        let scratch = Scratch::new("registry-emptied");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        registry
            .refresh(&target("account-a"), async {
                Ok(listing("account-a", vec![listed("claude-opus-5-5", None)]))
            })
            .await;
        registry.expire(Some("anthropic"));
        registry
            .refresh(&target("account-a"), async {
                Ok(listing("account-a", Vec::new()))
            })
            .await;
        let emptied = registry.view(&target("account-a"));
        assert_eq!(emptied.status.state, ListState::Error);
        assert_eq!(emptied.models, Vec::<ModelInfo>::new());
        assert!(emptied.status.message.is_some());
        assert!(!emptied.due);
        let restarted = Registry::new(DiskCache::new(path));
        assert_eq!(
            restarted.view(&target("account-a")).models,
            Vec::<ModelInfo>::new()
        );
    }

    #[tokio::test]
    async fn a_list_read_with_another_credential_is_shown_but_not_saved() {
        let scratch = Scratch::new("registry-switched");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        registry
            .refresh(&target("account-a"), async {
                Ok(Listing {
                    models: vec![listed("claude-opus-5-5", None)],
                    account: Some("api-key-b".to_owned()),
                    notice: Some(
                        "Using your saved API key because the sign-in was revoked.".to_owned(),
                    ),
                })
            })
            .await;
        let view = registry.view(&target("account-a"));
        assert_eq!(view.status.state, ListState::Ok);
        assert_eq!(view.models.len(), 1);
        assert!(
            view.status
                .message
                .as_deref()
                .is_some_and(|message| message.contains("API key"))
        );
        assert!(!path.exists());
    }

    #[test]
    fn the_status_wire_shape_uses_snake_case_states() {
        let status = super::ProviderStatus {
            provider: "openai".to_owned(),
            state: ListState::NeedsLogin,
            message: Some("Sign in again.".to_owned()),
        };
        let wire = serde_json::to_value(&status).unwrap();
        assert_eq!(wire["state"], "needs_login");
        assert_eq!(wire["provider"], "openai");
        assert_eq!(serde_json::to_value(ListState::Stale).unwrap(), "stale");
    }
}
