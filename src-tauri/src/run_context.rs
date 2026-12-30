use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bh_router::AgentRole;
use tokio::time::Instant;

const MAX_RECORDED_USAGES: usize = 50;

pub struct Fallback {
    pub targets: Vec<(String, String)>,
    pub settings: bh_config::Settings,
    pub resolve: crate::subagents::RoleResolver,
}

pub struct RunContext {
    pub servers: Vec<bh_types::McpServerSpec>,
    pub projects: Vec<bh_config::ProjectEntry>,
    pub id: String,
    pub parent_id: Option<String>,
    pub parent_call_id: Option<String>,
    pub role: Option<AgentRole>,
    pub worktree: Option<String>,
    pub clock: ActiveClock,
    pub delegates: Option<Arc<crate::subagents::Runtime>>,
    pub learning: Option<Arc<crate::learning::Recorder>>,
    model: Mutex<Option<String>>,
    context_limit: AtomicU32,
    pub enforce_catalog: bool,
    pub goal: Option<String>,
    pub single_turn: bool,
    pub compact_tokens: Option<u32>,
    pub archive: Mutex<crate::context_archive::Archive>,
    pub compaction: bh_config::CompactionSettings,
    pub tool_access: bh_router::ToolAccess,
    pub bus: Option<Arc<crate::messaging::AgentBus>>,
    pub app: Option<Arc<dyn crate::app_control::AppControl>>,
    pub fallback: Option<Arc<Fallback>>,
    step_limit: AtomicUsize,
    iterations: AtomicUsize,
    calls: AtomicUsize,
    usage: Mutex<Vec<bh_types::ipc::RequestUsage>>,
    pub ledger: Option<Ledger>,
}

#[derive(Clone)]
pub struct Ledger {
    pub store: Arc<bh_store::Store>,
    pub session: String,
    pub keep: bool,
    pub budget: bh_config::BudgetSettings,
    price: Arc<Mutex<Option<bh_types::Price>>>,
    unkept: Arc<std::sync::atomic::AtomicU64>,
    turn: Arc<std::sync::atomic::AtomicU64>,
}

impl Ledger {
    pub fn new(
        store: Arc<bh_store::Store>,
        session: String,
        keep: bool,
        budget: bh_config::BudgetSettings,
        price: Option<bh_types::Price>,
    ) -> Self {
        Self {
            store,
            session,
            keep,
            budget,
            price: Arc::new(Mutex::new(price)),
            unkept: Arc::default(),
            turn: Arc::default(),
        }
    }

    pub fn for_child(&self) -> Self {
        Self {
            price: Arc::default(),
            ..self.clone()
        }
    }

    pub fn set_price(&self, price: Option<bh_types::Price>) {
        *self.price.lock().unwrap_or_else(PoisonError::into_inner) = price;
    }

    pub fn charge(&self, usage: bh_types::Usage) -> Option<bh_types::ipc::SessionTotals> {
        let price = *self.price.lock().unwrap_or_else(PoisonError::into_inner);
        let cost = bh_types::request_cost(price, usage, crate::automations::now_secs());
        let turn = cost.map(|cost| {
            self.turn
                .fetch_add(cost, Ordering::AcqRel)
                .saturating_add(cost)
        });
        if self.keep {
            let mut totals = self.store.add_usage(&self.session, usage, cost)?;
            totals.turn_micros = turn;
            return Some(totals);
        }
        let cost = cost.unwrap_or_default();
        self.store.add_spend(cost);
        self.unkept.fetch_add(cost, Ordering::AcqRel);
        None
    }

    pub fn over_budget(&self) -> Option<String> {
        let spent = self
            .store
            .session_cost(&self.session)
            .saturating_add(self.unkept.load(Ordering::Acquire));
        if let Some(limit) = self.budget.conversation()
            && spent >= limit
        {
            return Some(format!(
                "The estimated cost of this conversation is {}, which reaches its limit of {}. Raise or clear the limit in Settings, under Context, to go on.",
                bh_types::dollars(spent),
                bh_types::dollars(limit)
            ));
        }
        let spent = self.store.spent_last_day();
        if let Some(limit) = self.budget.day()
            && spent >= limit
        {
            return Some(format!(
                "Estimated spending in the last 24 hours is {}, which reaches the limit of {}. Raise or clear the limit in Settings, under Context, or go on later.",
                bh_types::dollars(spent),
                bh_types::dollars(limit)
            ));
        }
        None
    }

    pub fn save(&self) {
        if let Err(error) = self.store.save_usage() {
            tracing::warn!(%error, "the token totals of this conversation were not saved");
        }
    }
}

impl crate::turn::FrameSink for Ledger {
    fn send(&self, frame: bh_types::ipc::StreamFrame) -> Result<(), String> {
        if let bh_types::ipc::StreamFrame::Usage(request) = frame
            && let Some(usage) = request.usage
        {
            self.charge(usage);
        }
        Ok(())
    }
}

impl RunContext {
    pub fn root(id: String) -> Self {
        Self {
            id,
            servers: Vec::new(),
            projects: Vec::new(),
            parent_id: None,
            parent_call_id: None,
            role: None,
            worktree: None,
            model: Mutex::new(None),
            clock: ActiveClock::at(Instant::now()),
            delegates: None,
            learning: None,
            context_limit: AtomicU32::new(0),
            enforce_catalog: false,
            goal: None,
            single_turn: false,
            compact_tokens: None,
            archive: Mutex::default(),
            compaction: bh_config::CompactionSettings::default(),
            tool_access: bh_router::ToolAccess::Role,
            bus: None,
            app: None,
            fallback: None,
            step_limit: AtomicUsize::new(0),
            iterations: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            usage: Mutex::new(Vec::new()),
            ledger: None,
        }
    }

    pub fn claim_start(&self, role: AgentRole) -> Result<StartClaim<'_>, &'static str> {
        if self.role.is_some() || role == AgentRole::Orchestrator {
            return Err("Child agents cannot start another agent.");
        }
        Ok(StartClaim { parent: self, role })
    }

    pub fn model(&self) -> Option<String> {
        self.model
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn set_model(&self, provider: &str, model: &str) {
        *self.model.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(format!("{provider}/{model}"));
    }

    pub fn context_limit(&self) -> Option<u32> {
        match self.context_limit.load(Ordering::Acquire) {
            0 => None,
            limit => Some(limit),
        }
    }

    pub fn set_context_limit(&self, limit: Option<u32>) {
        self.context_limit
            .store(limit.unwrap_or(0), Ordering::Release);
    }

    pub fn set_step_limit(&self, limit: Option<usize>) {
        self.step_limit.store(limit.unwrap_or(0), Ordering::Release);
    }

    pub fn on_last_step(&self) -> bool {
        let limit = self.step_limit.load(Ordering::Acquire);
        limit > 0 && self.iterations.load(Ordering::Acquire) >= limit
    }

    pub fn note_iteration(&self) {
        self.iterations.fetch_add(1, Ordering::AcqRel);
    }

    pub fn note_tool(&self) {
        self.calls.fetch_add(1, Ordering::AcqRel);
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.iterations.load(Ordering::Acquire),
            self.calls.load(Ordering::Acquire),
        )
    }

    pub fn note_usage(&self, usage: bh_types::ipc::RequestUsage) {
        let mut requests = self.usage.lock().unwrap_or_else(PoisonError::into_inner);
        if requests.len() >= MAX_RECORDED_USAGES {
            requests.remove(0);
        }
        requests.push(usage);
    }

    pub fn usages(&self) -> Vec<bh_types::ipc::RequestUsage> {
        self.usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn approval_id(&self, call_id: &str) -> String {
        if self.role.is_some() {
            format!("{}:{call_id}", self.id)
        } else {
            call_id.to_owned()
        }
    }

    pub fn allowance_scope<'a>(&'a self, session: &'a str) -> &'a str {
        if self.role.is_some() {
            &self.id
        } else {
            session
        }
    }
}

pub struct StartClaim<'a> {
    parent: &'a RunContext,
    role: AgentRole,
}

impl StartClaim<'_> {
    pub fn child(self, id: String, parent_call_id: String) -> RunContext {
        RunContext {
            projects: Vec::new(),
            servers: Vec::new(),
            id,
            parent_id: Some(self.parent.id.clone()),
            parent_call_id: Some(parent_call_id),
            role: Some(self.role),
            worktree: None,
            model: Mutex::new(None),
            clock: ActiveClock::at(Instant::now()),
            delegates: None,
            learning: None,
            context_limit: AtomicU32::new(0),
            enforce_catalog: self.parent.enforce_catalog,
            goal: None,
            single_turn: false,
            compact_tokens: self.parent.compact_tokens,
            archive: Mutex::default(),
            compaction: self.parent.compaction,
            tool_access: self.parent.tool_access,
            bus: self.parent.bus.clone(),
            app: None,
            fallback: None,
            step_limit: AtomicUsize::new(0),
            iterations: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            usage: Mutex::new(Vec::new()),
            ledger: self.parent.ledger.as_ref().map(Ledger::for_child),
        }
    }
}

#[derive(Default)]
struct Pauses {
    depth: usize,
    started: Option<Instant>,
    total: Duration,
}

pub struct ActiveClock {
    started: Instant,
    pauses: Mutex<Pauses>,
}

pub struct ApprovalWait<'a>(&'a ActiveClock);

impl Drop for ApprovalWait<'_> {
    fn drop(&mut self) {
        self.0.resume_at(Instant::now());
    }
}

impl ActiveClock {
    fn at(started: Instant) -> Self {
        Self {
            started,
            pauses: Mutex::new(Pauses::default()),
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.elapsed_at(Instant::now())
    }

    fn elapsed_at(&self, now: Instant) -> Duration {
        let pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = pauses
            .started
            .map_or(Duration::ZERO, |start| now.saturating_duration_since(start));
        now.saturating_duration_since(self.started)
            .saturating_sub(pauses.total.saturating_add(pending))
    }

    pub fn pause(&self) -> ApprovalWait<'_> {
        self.pause_at(Instant::now());
        ApprovalWait(self)
    }

    fn pause_at(&self, now: Instant) {
        let mut pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        if pauses.depth == 0 {
            pauses.started = Some(now);
        }
        pauses.depth += 1;
    }

    fn resume_at(&self, now: Instant) {
        let mut pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        pauses.depth = pauses.depth.saturating_sub(1);
        if pauses.depth == 0
            && let Some(start) = pauses.started.take()
        {
            pauses.total = pauses
                .total
                .saturating_add(now.saturating_duration_since(start));
        }
    }
}

#[cfg(test)]
mod budget_tests {
    use std::sync::Arc;

    use bh_types::{Price, Rates, Usage};

    use super::Ledger;

    fn ledger(store: &Arc<bh_store::Store>, session: &str, keep: bool) -> Ledger {
        Ledger::new(
            Arc::clone(store),
            session.to_owned(),
            keep,
            bh_config::BudgetSettings {
                conversation_usd: Some(1.0),
                day_usd: Some(2.5),
            },
            Some(Price {
                base: Rates {
                    input: 1_000_000,
                    ..Rates::default()
                },
                ..Price::default()
            }),
        )
    }

    #[test]
    fn a_run_stops_at_the_conversation_limit_and_at_the_daily_limit() {
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(bh_store::Store::open(&folder.path().join("s.db")).unwrap());
        store.create_session("one", "One", None).unwrap();
        store.create_session("two", "Two", None).unwrap();
        let usage = |input_tokens| Usage {
            input_tokens,
            ..Usage::default()
        };
        let one = ledger(&store, "one", true);
        one.charge(usage(600_000));
        assert_eq!(one.over_budget(), None);
        let child = one.for_child();
        child.charge(usage(900_000));
        assert_eq!(one.over_budget(), None);
        child.set_price(Some(Price {
            base: Rates {
                input: 2_000_000,
                ..Rates::default()
            },
            ..Price::default()
        }));
        child.charge(usage(200_000));
        assert!(one.over_budget().unwrap().contains("$1.00"));
        let two = ledger(&store, "two", true);
        assert_eq!(two.over_budget(), None);
        let hidden = ledger(&store, "hidden", false);
        assert!(hidden.charge(usage(1_500_000)).is_none());
        assert!(hidden.over_budget().unwrap().contains("this conversation"));
        assert!(two.over_budget().unwrap().contains("24 hours"));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bh_router::AgentRole;
    use tokio::time::Instant;

    use super::{ActiveClock, RunContext};

    #[test]
    fn child_identity_preserves_parent_approval_ids_and_limits_nesting() {
        let parent = RunContext::root("root".to_owned());
        let child = parent
            .claim_start(AgentRole::Implementer)
            .unwrap()
            .child("child-1".to_owned(), "delegate-call".to_owned());
        assert_eq!(parent.approval_id("call-1"), "call-1");
        assert_eq!(child.approval_id("call-1"), "child-1:call-1");
        assert_eq!(parent.allowance_scope("session-1"), "session-1");
        assert_eq!(child.allowance_scope("session-1"), "child-1");
        assert!(child.claim_start(AgentRole::Reviewer).is_err());
        assert!(parent.claim_start(AgentRole::Orchestrator).is_err());
    }

    #[test]
    fn a_turn_can_start_any_number_of_children() {
        let parent = RunContext::root("root".to_owned());
        for index in 0..100 {
            parent
                .claim_start(AgentRole::Reviewer)
                .unwrap()
                .child(format!("child-{index}"), "call".to_owned());
        }
        assert!(parent.claim_start(AgentRole::Reviewer).is_ok());
    }

    #[test]
    fn usage_keeps_the_latest_requests_when_the_history_is_full() {
        let context = RunContext::root("usage".to_owned());
        for index in 0..60_u64 {
            context.note_usage(bh_types::ipc::RequestUsage {
                totals: None,
                cache: None,
                usage: Some(bh_types::Usage {
                    input_tokens: index,
                    ..bh_types::Usage::default()
                }),
                context: None,
            });
        }
        let usages = context.usages();
        assert_eq!(usages.len(), 50);
        assert_eq!(
            usages
                .first()
                .and_then(|usage| usage.usage)
                .map(|usage| usage.input_tokens),
            Some(10)
        );
        assert_eq!(
            usages
                .last()
                .and_then(|usage| usage.usage)
                .map(|usage| usage.input_tokens),
            Some(59)
        );
    }

    #[test]
    fn iterations_and_tool_calls_are_counted_without_a_cap() {
        let parent = RunContext::root("root".to_owned());
        let child = parent
            .claim_start(AgentRole::Tester)
            .unwrap()
            .child("child".to_owned(), "call".to_owned());
        for _ in 0..2000 {
            child.note_iteration();
            child.note_tool();
        }
        parent.note_tool();
        assert_eq!(child.counts(), (2000, 2000));
        assert_eq!(parent.counts(), (0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn active_time_freezes_during_human_approval() {
        let context = RunContext::root("clock".to_owned());
        let waiting = context.clock.pause();
        tokio::time::advance(Duration::from_secs(600)).await;
        assert!(context.clock.elapsed() < Duration::from_secs(1));
        drop(waiting);
        tokio::time::advance(Duration::from_secs(179)).await;
        assert!(context.clock.elapsed() >= Duration::from_secs(179));
    }

    #[test]
    fn approval_wait_does_not_consume_active_seconds() {
        let start = Instant::now();
        let clock = ActiveClock::at(start);
        clock.pause_at(start + Duration::from_secs(10));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(100)),
            Duration::from_secs(10)
        );
        clock.resume_at(start + Duration::from_secs(100));
        assert_eq!(
            clock.elapsed_at(start + Duration::from_secs(120)),
            Duration::from_secs(30)
        );
    }
}
