use std::{
    collections::HashMap,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tokio::sync::Notify;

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
    pub provider_name: String,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub provider: String,
    pub name: String,
    pub account: Option<String>,
}

pub struct Claim {
    generation: u64,
}

struct InFlight<'registry> {
    registry: &'registry Registry,
    provider: &'registry str,
    generation: u64,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        let mut slots = self.registry.slots();
        if let Some(slot) = slots.get_mut(self.provider)
            && slot.generation == self.generation
        {
            slot.in_flight = false;
        }
        drop(slots);
        self.registry.settled.notify_waiters();
    }
}

impl Target {
    fn disk_key(&self) -> Option<String> {
        if self.provider == "vercel" {
            return None;
        }
        self.account
            .as_ref()
            .map(|account| format!("{}:{account}", self.provider))
    }
}

#[cfg(test)]
mod key_tests {
    use super::Target;

    #[test]
    fn the_antigravity_target_keeps_one_stable_cache_key() {
        let target = Target {
            provider: "antigravity".to_owned(),
            name: "Antigravity".to_owned(),
            account: Some("local".to_owned()),
        };
        assert_eq!(target.disk_key().as_deref(), Some("antigravity:local"));
    }
}

pub struct View {
    pub models: Vec<ModelInfo>,
    pub status: ProviderStatus,
}

struct Slot {
    account: Option<String>,
    generation: u64,
    in_flight: bool,
    models: Vec<ModelInfo>,
    fetched_at: Option<Instant>,
    failed_at: Option<Instant>,
    state: ListState,
    message: Option<String>,
}

impl Slot {
    fn due(&self) -> bool {
        !self.in_flight
            && self.fetched_at.is_none_or(|at| at.elapsed() >= FRESH_FOR)
            && self
                .failed_at
                .is_none_or(|at| at.elapsed() >= RETRY_AFTER_FAILURE)
    }

    fn shown(&self) -> (ListState, Option<String>, Vec<ModelInfo>) {
        (self.state, self.message.clone(), self.models.clone())
    }

    fn view(&self, target: &Target) -> View {
        let stale = self.state != ListState::Ok;
        View {
            models: self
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
                provider_name: target.name.clone(),
                state: self.state,
                message: self.message.clone(),
            },
        }
    }
}

pub struct Registry {
    disk: DiskCache,
    slots: Mutex<HashMap<String, Slot>>,
    generations: AtomicU64,
    settled: Notify,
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
        family: Some(model.family.clone()),
        group: Some(model.group.clone()),
        free: model.free,
        tools: model.tools,
        vision: model.vision,
        price: model.price,
        api: model.api.clone(),
    }
}

impl Registry {
    pub fn new(disk: DiskCache) -> Self {
        Self {
            disk,
            slots: Mutex::new(HashMap::new()),
            generations: AtomicU64::new(0),
            settled: Notify::new(),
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
                    .map(|model| super::restored_model(target, model))
                    .collect()
            });
        let state = if models.is_empty() {
            ListState::Loading
        } else {
            ListState::Stale
        };
        Slot {
            account: target.account.clone(),
            generation: self.generations.fetch_add(1, Ordering::Relaxed),
            in_flight: false,
            models,
            fetched_at: None,
            failed_at: None,
            state,
            message: None,
        }
    }

    fn slot_for<'slots>(
        &self,
        slots: &'slots mut HashMap<String, Slot>,
        target: &Target,
    ) -> &'slots mut Slot {
        let slot = slots
            .entry(target.provider.clone())
            .or_insert_with(|| self.seed(target));
        if slot.account != target.account {
            *slot = self.seed(target);
        }
        slot
    }

    #[cfg(test)]
    pub fn view(&self, target: &Target) -> View {
        let mut slots = self.slots();
        self.slot_for(&mut slots, target).view(target)
    }

    #[cfg(test)]
    pub fn is_due(&self, target: &Target) -> bool {
        let mut slots = self.slots();
        self.slot_for(&mut slots, target).due()
    }

    pub fn snapshot(&self, targets: &[&Target]) -> Vec<View> {
        let mut slots = self.slots();
        targets
            .iter()
            .map(|target| self.slot_for(&mut slots, target).view(target))
            .collect()
    }

    pub fn claim(&self, target: &Target) -> Option<Claim> {
        let mut slots = self.slots();
        let slot = self.slot_for(&mut slots, target);
        if !slot.due() {
            return None;
        }
        slot.in_flight = true;
        Some(Claim {
            generation: slot.generation,
        })
    }

    pub async fn wait_while_loading(&self, targets: &[&Target], patience: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + patience;
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            let loading = {
                let mut slots = self.slots();
                targets.iter().any(|target| {
                    let slot = self.slot_for(&mut slots, target);
                    slot.in_flight && slot.state == ListState::Loading
                })
            };
            if !loading {
                return true;
            }
            if tokio::time::timeout_at(deadline, settled).await.is_err() {
                return false;
            }
        }
    }

    pub async fn refresh(
        &self,
        target: &Target,
        claim: Claim,
        fetch: impl Future<Output = Result<Listing, Failure>>,
    ) -> bool {
        let _in_flight = InFlight {
            registry: self,
            provider: &target.provider,
            generation: claim.generation,
        };
        let outcome = tokio::time::timeout(LIST_DEADLINE, fetch)
            .await
            .unwrap_or_else(|_| {
                Err(Failure::Failed(
                    "The model list took too long to arrive.".to_owned(),
                ))
            });
        self.settle(target, &claim, outcome)
    }

    fn settle(&self, target: &Target, claim: &Claim, outcome: Result<Listing, Failure>) -> bool {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&target.provider) else {
            return false;
        };
        if slot.generation != claim.generation {
            return false;
        }
        let before = slot.shown();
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
                    tracing::warn!(provider = %target.provider, "the provider lists no models");
                    slot.state = ListState::Error;
                    slot.message = Some(listing.notice.unwrap_or_else(|| EMPTY_ACCOUNT.to_owned()));
                } else {
                    slot.state = ListState::Ok;
                    slot.message = listing.notice;
                }
            }
            Err(failure) => {
                if target.provider == "vercel" {
                    slot.models.clear();
                    slot.fetched_at = None;
                }
                slot.failed_at = Some(Instant::now());
                let (state, message) = match failure {
                    Failure::NeedsLogin(message) => (ListState::NeedsLogin, message),
                    Failure::Failed(message) if slot.models.is_empty() => {
                        (ListState::Error, message)
                    }
                    Failure::Failed(message) => (ListState::Stale, message),
                };
                if state == ListState::NeedsLogin {
                    tracing::debug!(provider = %target.provider, "the provider is not signed in");
                } else {
                    tracing::warn!(provider = %target.provider, ?state, "the model list is not current");
                }
                slot.state = state;
                slot.message = Some(message);
            }
        }
        slot.in_flight = false;
        slot.shown() != before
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

    pub fn context_limit(&self, provider: &str, model: &str) -> Option<u32> {
        self.slots()
            .get(provider)?
            .models
            .iter()
            .find(|listed| listed.id == model)?
            .context_window
    }

    pub fn efforts(&self, provider: &str, model: &str) -> Option<Vec<String>> {
        Some(
            self.slots()
                .get(provider)?
                .models
                .iter()
                .find(|listed| listed.id == model)?
                .efforts
                .clone(),
        )
    }

    pub fn output_limit(&self, provider: &str, model: &str) -> Option<u32> {
        self.slots()
            .get(provider)?
            .models
            .iter()
            .find(|listed| listed.id == model)?
            .max_output
    }

    pub fn model_protocol(
        &self,
        provider: &str,
        model: &str,
    ) -> Option<(Option<String>, Option<bool>)> {
        let slots = self.slots();
        let listed = slots
            .get(provider)?
            .models
            .iter()
            .find(|listed| listed.id == model)?;
        Some((listed.api.clone(), listed.tools))
    }

    pub fn price(&self, provider: &str, model: &str) -> Option<bh_types::Price> {
        let slots = self.slots();
        let listed = slots
            .get(provider)?
            .models
            .iter()
            .find(|listed| listed.id == model)?;
        listed
            .price
            .or_else(|| listed.free.then(bh_types::Price::default))
    }

    pub fn vision(&self, provider: &str, model: &str) -> Option<bool> {
        self.slots()
            .get(provider)?
            .models
            .iter()
            .find(|listed| listed.id == model)?
            .vision
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use super::{Failure, ListState, Listing, Registry, Target};
    use crate::catalog::{ModelInfo, built_in_model, disk::DiskCache, scratch::Scratch};

    async fn refresh(
        registry: &Registry,
        target: &Target,
        fetch: impl Future<Output = Result<Listing, Failure>>,
    ) -> bool {
        match registry.claim(target) {
            Some(claim) => registry.refresh(target, claim, fetch).await,
            None => false,
        }
    }

    fn unowned(models: Vec<ModelInfo>) -> Listing {
        Listing {
            models,
            account: None,
            notice: None,
        }
    }

    fn named(provider: &str) -> Target {
        Target {
            provider: provider.to_owned(),
            name: provider.to_uppercase(),
            account: None,
        }
    }

    fn announce_due(
        registry: &Arc<Registry>,
        targets: &[Target],
        fetches: &Arc<AtomicUsize>,
        events: &tokio::sync::mpsc::UnboundedSender<String>,
    ) {
        for (index, target) in targets.iter().enumerate() {
            let Some(claim) = registry.claim(target) else {
                continue;
            };
            let registry = Arc::clone(registry);
            let target = target.clone();
            let fetches = Arc::clone(fetches);
            let events = events.clone();
            tokio::spawn(async move {
                fetches.fetch_add(1, Ordering::SeqCst);
                let delay = Duration::from_millis(10 * (u64::try_from(index).unwrap() + 1));
                let changed = registry
                    .refresh(&target, claim, async move {
                        tokio::time::sleep(delay).await;
                        Ok(unowned(vec![listed("model-a", None)]))
                    })
                    .await;
                if changed {
                    events.send(target.provider).unwrap();
                }
            });
        }
    }

    #[tokio::test]
    async fn each_provider_announces_its_list_once_while_the_ui_keeps_reloading() {
        let scratch = Scratch::new("registry-storm");
        let registry = Arc::new(Registry::new(DiskCache::new(scratch.cache_file())));
        let targets: Vec<Target> = (0..6).map(|index| named(&format!("p{index}"))).collect();
        let fetches = Arc::new(AtomicUsize::new(0));
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        announce_due(&registry, &targets, &fetches, &sender);
        let mut announced = Vec::new();
        while let Ok(Some(provider)) =
            tokio::time::timeout(Duration::from_millis(300), events.recv()).await
        {
            announced.push(provider);
            announce_due(&registry, &targets, &fetches, &sender);
        }
        announced.sort();
        announced.dedup();
        assert_eq!(announced.len(), targets.len());
        assert_eq!(fetches.load(Ordering::SeqCst), targets.len());
        let views = registry.snapshot(&targets.iter().collect::<Vec<_>>());
        assert!(views.iter().all(|view| view.status.state == ListState::Ok));
        assert!(
            targets
                .iter()
                .all(|target| registry.claim(target).is_none())
        );
    }

    #[tokio::test]
    async fn a_refresh_that_changes_nothing_is_not_announced() {
        let scratch = Scratch::new("registry-unchanged");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let target = named("p0");
        let first = refresh(&registry, &target, async {
            Ok(unowned(vec![listed("model-a", None)]))
        })
        .await;
        assert!(first);
        registry.expire(None);
        let again = refresh(&registry, &target, async {
            Ok(unowned(vec![listed("model-a", None)]))
        })
        .await;
        assert!(!again);
        assert!(
            !refresh(&registry, &target, async {
                panic!("a current list is not fetched")
            })
            .await
        );
    }

    #[tokio::test]
    async fn a_provider_in_flight_is_not_claimed_twice_and_is_waited_for() {
        let scratch = Scratch::new("registry-flight");
        let registry = Arc::new(Registry::new(DiskCache::new(scratch.cache_file())));
        let target = named("p0");
        let claim = registry.claim(&target).expect("a new provider is due");
        assert!(registry.claim(&target).is_none());
        assert!(!registry.is_due(&target));
        let running = {
            let registry = Arc::clone(&registry);
            let target = target.clone();
            tokio::spawn(async move {
                registry
                    .refresh(&target, claim, async {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok(unowned(vec![listed("model-a", None)]))
                    })
                    .await
            })
        };
        assert!(
            registry
                .wait_while_loading(&[&target], Duration::from_secs(5))
                .await
        );
        assert!(running.await.unwrap());
        assert_eq!(registry.view(&target).status.state, ListState::Ok);
        assert_eq!(registry.view(&target).status.provider_name, "P0");
    }

    #[tokio::test]
    async fn a_refresh_for_a_replaced_slot_is_dropped() {
        let scratch = Scratch::new("registry-replaced");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let target = named("p0");
        let claim = registry.claim(&target).unwrap();
        registry.invalidate("p0");
        let changed = registry
            .refresh(&target, claim, async {
                Ok(unowned(vec![listed("model-a", None)]))
            })
            .await;
        assert!(!changed);
        assert_eq!(registry.view(&target).status.state, ListState::Loading);
        assert!(registry.claim(&target).is_some());
    }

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
            name: "Anthropic".to_owned(),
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
        assert!(registry.is_due(&target("account-a")));
        refresh(&registry, &target("account-a"), async {
            Err(Failure::Failed(
                "Anthropic could not list models right now (status 503).".to_owned(),
            ))
        })
        .await;
        let failed = registry.view(&target("account-a"));
        assert_eq!(failed.status.state, ListState::Error);
        assert_eq!(failed.models, Vec::<ModelInfo>::new());
        assert!(!registry.is_due(&target("account-a")));
        assert!(
            failed
                .status
                .message
                .as_deref()
                .is_some_and(|message| message.contains("503"))
        );
    }

    #[tokio::test]
    async fn model_protocol_survives_restart_and_is_replaced_on_refresh() {
        let scratch = Scratch::new("registry-protocol");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        let mut target = target("account");
        target.provider = "opencode".into();
        let mut model = listed("model", None);
        model.provider = target.provider.clone();
        model.api = Some("messages".into());
        model.tools = Some(false);
        refresh(&registry, &target, async {
            Ok(listing("account", vec![model]))
        })
        .await;
        let restored = Registry::new(DiskCache::new(path));
        restored.view(&target);
        assert_eq!(
            restored.model_protocol("opencode", "model"),
            Some((Some("messages".into()), Some(false)))
        );
        refresh(&restored, &target, async {
            Ok(listing("account", vec![listed("new", None)]))
        })
        .await;
        assert_eq!(restored.model_protocol("opencode", "model"), None);
    }

    #[tokio::test]
    async fn a_listed_account_is_saved_and_shown_stale_after_a_restart_and_a_failure() {
        let scratch = Scratch::new("registry-restart");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        refresh(&registry, &target("account-a"), async {
            Ok(listing(
                "account-a",
                vec![listed("claude-opus-5-5", Some(128_000))],
            ))
        })
        .await;
        let fresh = registry.view(&target("account-a"));
        assert_eq!(fresh.status.state, ListState::Ok);
        assert!(!registry.is_due(&target("account-a")));
        assert!(fresh.models.iter().all(|model| !model.stale));
        assert_eq!(
            registry.output_limit("anthropic", "claude-opus-5-5"),
            Some(128_000)
        );

        let restarted = Registry::new(DiskCache::new(path));
        let seeded = restarted.view(&target("account-a"));
        assert_eq!(seeded.status.state, ListState::Stale);
        assert!(restarted.is_due(&target("account-a")));
        assert_eq!(seeded.models.len(), 1);
        assert!(seeded.models[0].stale);
        assert_eq!(seeded.models[0].label, "claude-opus-5-5 label");
        assert_eq!(seeded.models[0].provider_name, "Anthropic");
        refresh(&restarted, &target("account-a"), async {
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
        refresh(&registry, &target("account-a"), async {
            Ok(listing("account-a", vec![listed("claude-opus-5-5", None)]))
        })
        .await;
        registry.expire(Some("anthropic"));
        assert!(registry.is_due(&target("account-a")));
        refresh(&registry, &target("account-a"), async {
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
        refresh(&registry, &target("account-a"), async {
            Ok(listing("account-a", vec![listed("claude-a", None)]))
        })
        .await;
        refresh(&registry, &target("account-a"), async {
            panic!("a current list is not fetched again")
        })
        .await;
        assert_eq!(registry.view(&target("account-a")).models[0].id, "claude-a");
    }

    #[tokio::test]
    async fn vercel_does_not_restore_or_reuse_models_after_access_is_denied() {
        let scratch = Scratch::new("registry-vercel");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        let gateway = Target {
            provider: "vercel".to_owned(),
            name: "Vercel AI Gateway".to_owned(),
            account: Some("account-a".to_owned()),
        };
        refresh(&registry, &gateway, async {
            Ok(listing(
                "account-a",
                vec![listed("deepseek/deepseek-v4.1-flash", None)],
            ))
        })
        .await;
        assert_eq!(registry.view(&gateway).models.len(), 1);
        assert!(!path.exists());
        registry.expire(Some(&gateway.provider));
        refresh(&registry, &gateway, async {
            Err(Failure::Failed("Access denied.".to_owned()))
        })
        .await;
        let view = registry.view(&gateway);
        assert_eq!(view.models, [] as [ModelInfo; 0]);
        assert_eq!(view.status.state, ListState::Error);
    }

    #[tokio::test]
    async fn a_list_without_an_account_is_kept_in_memory_only() {
        let scratch = Scratch::new("registry-memory");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        let compatible = Target {
            provider: "openrouter".to_owned(),
            name: "OpenRouter".to_owned(),
            account: None,
        };
        refresh(&registry, &compatible, async {
            Ok(unowned(vec![listed("model-a", None)]))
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
        refresh(&registry, &target("account-a"), async {
            Ok(listing("account-a", vec![listed("claude-opus-5-5", None)]))
        })
        .await;
        registry.expire(Some("anthropic"));
        refresh(&registry, &target("account-a"), async {
            Ok(listing("account-a", Vec::new()))
        })
        .await;
        let emptied = registry.view(&target("account-a"));
        assert_eq!(emptied.status.state, ListState::Error);
        assert_eq!(emptied.models, Vec::<ModelInfo>::new());
        assert!(emptied.status.message.is_some());
        assert!(!registry.is_due(&target("account-a")));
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
        refresh(&registry, &target("account-a"), async {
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
            provider_name: "OpenAI".to_owned(),
            state: ListState::NeedsLogin,
            message: Some("Sign in again.".to_owned()),
        };
        let wire = serde_json::to_value(&status).unwrap();
        assert_eq!(wire["state"], "needs_login");
        assert_eq!(wire["provider"], "openai");
        assert_eq!(wire["providerName"], "OpenAI");
        assert_eq!(serde_json::to_value(ListState::Stale).unwrap(), "stale");
    }
}
