use std::{
    future::Future,
    pin::Pin,
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use bh_provider::{Provider, ProviderRequest};
use serde_json::json;

use crate::commands::AppState;

const MAX_SESSIONS: usize = 8;
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(30);
const WARM_TIMEOUT: Duration = Duration::from_secs(90);

static ENABLED: AtomicBool = AtomicBool::new(false);
static INTERVAL_MINUTES: AtomicU32 = AtomicU32::new(15);

struct Entry {
    session: String,
    request: ProviderRequest,
    active_at: u64,
    warmed_at: u64,
}

fn store() -> &'static Mutex<Vec<Entry>> {
    static STORE: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock() -> std::sync::MutexGuard<'static, Vec<Entry>> {
    store().lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn configure(enabled: bool, interval_minutes: u32) {
    ENABLED.store(enabled, Ordering::Release);
    INTERVAL_MINUTES.store(interval_minutes.max(1), Ordering::Release);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn interval() -> Duration {
    Duration::from_secs(u64::from(INTERVAL_MINUTES.load(Ordering::Acquire).max(1)) * 60)
}

pub fn remember(session: &str, request: &ProviderRequest) {
    if !enabled() {
        return;
    }
    if !request.cache.enabled || !request.cache.warm_prefix || request.messages.is_empty() {
        return;
    }
    let now = crate::automations::now_secs();
    let mut entries = lock();
    if let Some(entry) = entries.iter_mut().find(|entry| entry.session == session) {
        entry.request = request.clone();
        entry.active_at = now;
        return;
    }
    if entries.len() >= MAX_SESSIONS
        && let Some((oldest, _)) = entries
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.active_at)
    {
        entries.remove(oldest);
    }
    entries.push(Entry {
        session: session.to_owned(),
        request: request.clone(),
        active_at: now,
        warmed_at: 0,
    });
}

pub fn touch(session: &str) {
    let now = crate::automations::now_secs();
    if let Some(entry) = lock().iter_mut().find(|entry| entry.session == session) {
        entry.active_at = now;
    }
}

fn select_due(
    entries: &[Entry],
    now: u64,
    idle: u64,
    active: &(dyn Fn(&str) -> bool + Sync),
) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| {
            now.saturating_sub(entry.active_at) >= idle
                && now.saturating_sub(entry.warmed_at) >= idle
                && !active(&entry.session)
        })
        .map(|entry| entry.session.clone())
        .collect()
}

type ResolveFuture<'a> =
    Pin<Box<dyn Future<Output = Option<std::sync::Arc<dyn Provider>>> + Send + 'a>>;
type Resolver<'a> = &'a (dyn Fn(&str) -> ResolveFuture<'a> + Sync);

pub async fn warm_due(
    now: u64,
    idle: u64,
    active: &(dyn Fn(&str) -> bool + Sync),
    resolve: Resolver<'_>,
    note: &(dyn Fn(&str, bh_types::Usage) + Sync),
) -> usize {
    let due = {
        let entries = lock();
        select_due(&entries, now, idle, active)
    };
    let mut warmed = 0;
    for session in due {
        let Some(request) = lock()
            .iter()
            .find(|entry| entry.session == session)
            .map(|entry| entry.request.clone())
        else {
            continue;
        };
        let Some(provider) = resolve(&session).await else {
            continue;
        };
        let ok = match provider.warm_prefix(&request) {
            Some(future) => match tokio::time::timeout(WARM_TIMEOUT, future).await {
                Ok(Ok(usage)) => {
                    note(&session, usage);
                    true
                }
                _ => false,
            },
            None => false,
        };
        if let Some(entry) = lock().iter_mut().find(|entry| entry.session == session) {
            entry.warmed_at = now;
        }
        tracing::debug!(session = %session, ok, "idle cache warm");
        if ok {
            warmed += 1;
        }
    }
    warmed
}

pub async fn pass(state: &AppState) -> usize {
    if !enabled() || crate::privacy::zero_data_retention() {
        return 0;
    }
    let settings = state.settings();
    if settings.idle_warming.interval_minutes == 0 {
        return 0;
    }
    let idle = interval().as_secs();
    let active = |session: &str| state.session_running(session);
    let price = std::sync::Mutex::new(None);
    let price = &price;
    let resolve = |session: &str| -> ResolveFuture<'_> {
        let settings = state.settings_for(session);
        let session = session.to_owned();
        Box::pin(async move {
            let resolved = tokio::time::timeout(
                RESOLVE_TIMEOUT,
                crate::providers::resolve(state, &settings, &session),
            )
            .await;
            resolved.ok().and_then(Result::ok).map(|resolved| {
                *price.lock().unwrap_or_else(PoisonError::into_inner) =
                    resolved.price(state.catalog(), &settings);
                resolved.provider
            })
        })
    };
    let note = |session: &str, usage| {
        if let Some(store) = state.history() {
            let price: Option<bh_types::Price> =
                *price.lock().unwrap_or_else(PoisonError::into_inner);
            let cost = bh_types::request_cost(price, usage, crate::automations::now_secs());
            store.add_usage(session, usage, cost);
        }
    };
    let warmed = warm_due(
        crate::automations::now_secs(),
        idle,
        &active,
        &resolve,
        &note,
    )
    .await;
    if warmed > 0 {
        if let Some(Err(error)) = state.history().map(|store| store.save_usage()) {
            tracing::warn!(%error, "the token totals of this conversation were not saved");
        }
        crate::audit::record("cache_warmed", json!({ "sessions": warmed }));
    }
    warmed
}

pub fn spawn(app: tauri::AppHandle) {
    use tauri::Manager as _;
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let state = app.state::<AppState>();
            pass(&state).await;
        }
    });
}

#[cfg(test)]
mod tests {
    type TestFuture<'a> = Pin<Box<dyn Future<Output = Option<Arc<dyn Provider>>> + Send + 'a>>;

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering as AtomicOrdering},
    };

    use bh_provider::{
        CachePlan, Provider, ProviderCapabilities, ProviderError, ProviderRequest, ProviderStream,
        ReasoningConfig, ReasoningDisplay,
    };
    use bh_types::{ContentBlock, Effort, Message, ProviderKind, Role, SystemPrompt, TextBlock};
    use futures_util::future::BoxFuture;
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct Counter {
        calls: AtomicUsize,
    }

    impl Provider for Counter {
        fn warm_prefix(
            &self,
            _request: &ProviderRequest,
        ) -> Option<BoxFuture<'_, Result<bh_types::Usage, ProviderError>>> {
            self.calls.fetch_add(1, AtomicOrdering::SeqCst);
            Some(Box::pin(async {
                Ok(bh_types::Usage {
                    input_tokens: 1,
                    output_tokens: 0,
                    ..bh_types::Usage::default()
                })
            }))
        }

        fn kind(&self) -> ProviderKind {
            ProviderKind::Anthropic
        }

        fn capabilities(&self, _model: &str) -> ProviderCapabilities {
            ProviderCapabilities {
                context_window: Some(200_000),
                max_output_tokens: 8_000,
                efforts: Vec::new(),
                reasoning_display: Vec::new(),
                tools: true,
                parallel_tool_calls: false,
                vision_input: false,
                cache: bh_provider::CacheCapabilities {
                    mode: bh_provider::CacheMode::ExplicitBreakpoints,
                    max_breakpoints: 0,
                    min_prefix_tokens: 0,
                    ttls: Vec::new(),
                    lookback_blocks: 0,
                },
                streaming_tool_args: false,
            }
        }

        fn stream(
            &self,
            _request: ProviderRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
            Box::pin(async {
                Err(ProviderError::Protocol {
                    message: "unused".to_owned(),
                })
            })
        }
    }

    fn request() -> ProviderRequest {
        ProviderRequest {
            model: "test-model".to_owned(),
            system: SystemPrompt::default(),
            messages: vec![Message {
                role: Role::User,
                origin: None,
                blocks: vec![ContentBlock::Text(TextBlock {
                    text: "hello".to_owned(),
                })],
            }],
            tools: Vec::new(),
            max_output_tokens: 10,
            reasoning: ReasoningConfig {
                effort: Effort::None,
                display: ReasoningDisplay::Summarized,
            },
            cache: CachePlan {
                enabled: true,
                warm_prefix: true,
                ..CachePlan::default()
            },
        }
    }

    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn nothing_is_remembered_while_the_setting_is_off() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        configure(false, 15);
        remember("a", &request());
        assert!(lock().iter().all(|entry| entry.session != "a"));
        configure(true, 15);
        remember("a", &request());
        remember("a", &request());
        assert_eq!(
            lock().iter().filter(|entry| entry.session == "a").count(),
            1
        );
        configure(false, 15);
        lock().clear();
    }

    #[test]
    fn warmable_requests_only_and_bounded_sessions() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        configure(true, 15);
        let mut plain = request();
        plain.cache.warm_prefix = false;
        remember("plain", &plain);
        assert!(lock().iter().all(|entry| entry.session != "plain"));
        for index in 0..(MAX_SESSIONS + 4) {
            remember(&format!("s{index}"), &request());
        }
        assert_eq!(lock().len(), MAX_SESSIONS);
        assert!(lock().iter().all(|entry| entry.session != "s0"));
        configure(false, 15);
        lock().clear();
    }

    #[test]
    fn select_due_respects_idle_time_activity_and_the_warm_interval() {
        let entries = vec![
            Entry {
                session: "ready".to_owned(),
                request: request(),
                active_at: 100,
                warmed_at: 0,
            },
            Entry {
                session: "just-active".to_owned(),
                request: request(),
                active_at: 190,
                warmed_at: 0,
            },
            Entry {
                session: "just-warmed".to_owned(),
                request: request(),
                active_at: 100,
                warmed_at: 190,
            },
            Entry {
                session: "running".to_owned(),
                request: request(),
                active_at: 100,
                warmed_at: 0,
            },
        ];
        let running = |session: &str| session == "running";
        assert_eq!(
            select_due(&entries, 200, 60, &running),
            vec!["ready".to_owned()]
        );
        assert_eq!(select_due(&entries, 150, 60, &running).len(), 0);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_due_session_is_warmed_through_its_provider() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        configure(true, 15);
        lock().clear();
        let now = crate::automations::now_secs();
        remember("warm-me", &request());
        if let Some(entry) = lock().iter_mut().find(|entry| entry.session == "warm-me") {
            entry.active_at = now - 3_600;
        }
        let counter = Arc::new(Counter {
            calls: AtomicUsize::new(0),
        });
        let provider: Arc<dyn Provider> = counter.clone();
        let resolve = |session: &str| -> TestFuture<'_> {
            let provider = Arc::clone(&provider);
            let _ = session;
            Box::pin(async move { Some(provider) })
        };
        let warmed = warm_due(now, 900, &|_| false, &resolve, &|_, _| {}).await;
        assert_eq!(warmed, 1);
        assert_eq!(counter.calls.load(AtomicOrdering::SeqCst), 1);
        let entry = lock()
            .iter()
            .find(|entry| entry.session == "warm-me")
            .map(|entry| entry.warmed_at)
            .unwrap();
        assert_eq!(entry, now);
        configure(false, 15);
        lock().clear();
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn an_empty_store_sends_nothing() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        configure(true, 15);
        lock().clear();
        let resolve = |_session: &str| -> TestFuture<'_> { Box::pin(async { None }) };
        let now = crate::automations::now_secs();
        assert_eq!(
            warm_due(now, 900, &|_| false, &resolve, &|_, _| {}).await,
            0
        );
        configure(false, 15);
    }

    #[test]
    fn interval_is_at_least_one_minute() {
        let _guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        configure(true, 0);
        assert_eq!(interval(), Duration::from_mins(1));
        configure(true, 25);
        assert_eq!(interval(), Duration::from_mins(25));
        configure(false, 15);
    }
}
