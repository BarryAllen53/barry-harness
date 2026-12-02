use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bh_router::AgentRole;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

#[derive(Default)]
pub struct RunBudget {
    total: AtomicUsize,
    children: AtomicUsize,
    starts: AtomicUsize,
}

fn increment(counter: &AtomicUsize, limit: usize) -> bool {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |value| {
            (value < limit).then_some(value + 1)
        })
        .is_ok()
}

impl RunBudget {
    pub fn charge(&self, child: bool) -> bool {
        if child && !increment(&self.children, 64) {
            return false;
        }
        if !increment(&self.total, 1000) {
            if child {
                self.children.fetch_sub(1, Ordering::AcqRel);
            }
            return false;
        }
        true
    }

    #[cfg(test)]
    pub fn used(&self) -> (usize, usize) {
        (
            self.total.load(Ordering::Acquire),
            self.children.load(Ordering::Acquire),
        )
    }
}

#[derive(Clone)]
pub struct ChildSlots(Arc<Semaphore>);

impl Default for ChildSlots {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(4)))
    }
}

impl ChildSlots {
    pub fn has_free(&self) -> bool {
        self.0.available_permits() > 0
    }

    pub fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.0).try_acquire_owned().ok()
    }
}

pub struct RunContext {
    pub id: String,
    pub parent_id: Option<String>,
    pub parent_call_id: Option<String>,
    pub role: Option<AgentRole>,
    pub budget: Arc<RunBudget>,
    pub clock: ActiveClock,
    pub delegates: Option<Arc<crate::subagents::Runtime>>,
    pub learning: Option<Arc<crate::learning::Recorder>>,
    pub context_limit: Option<u32>,
    iterations: AtomicUsize,
    calls: AtomicUsize,
    usage: Mutex<Vec<bh_types::ipc::RequestUsage>>,
}

impl RunContext {
    pub fn root(id: String) -> Self {
        Self {
            id,
            parent_id: None,
            parent_call_id: None,
            role: None,
            budget: Arc::new(RunBudget::default()),
            clock: ActiveClock::at(Instant::now(), Duration::from_secs(180)),
            delegates: None,
            learning: None,
            context_limit: None,
            iterations: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            usage: Mutex::new(Vec::new()),
        }
    }

    pub fn claim_start(&self, role: AgentRole) -> Result<StartClaim<'_>, &'static str> {
        if self.role.is_some() || role == AgentRole::Orchestrator {
            return Err("Child agents cannot start another agent.");
        }
        if !increment(&self.budget.starts, 6) {
            return Err("This turn reached the six-agent limit.");
        }
        Ok(StartClaim {
            parent: self,
            role,
            spent: false,
        })
    }

    pub fn charge_iteration(&self) -> bool {
        increment(&self.iterations, if self.role.is_some() { 32 } else { 500 })
    }

    pub fn charge_tool(&self) -> bool {
        if !increment(&self.calls, if self.role.is_some() { 64 } else { 1000 }) {
            return false;
        }
        if !self.budget.charge(self.role.is_some()) {
            self.calls.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        true
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.iterations.load(Ordering::Acquire),
            self.calls.load(Ordering::Acquire),
        )
    }

    pub fn note_usage(&self, usage: bh_types::ipc::RequestUsage) {
        let mut requests = self.usage.lock().unwrap_or_else(PoisonError::into_inner);
        if requests.len() < 50 {
            requests.push(usage);
        }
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
    spent: bool,
}

impl StartClaim<'_> {
    pub fn child(mut self, id: String, parent_call_id: String) -> RunContext {
        self.spent = true;
        RunContext {
            id,
            parent_id: Some(self.parent.id.clone()),
            parent_call_id: Some(parent_call_id),
            role: Some(self.role),
            budget: Arc::clone(&self.parent.budget),
            clock: ActiveClock::at(Instant::now(), Duration::from_secs(180)),
            delegates: None,
            learning: None,
            context_limit: None,
            iterations: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            usage: Mutex::new(Vec::new()),
        }
    }
}

impl Drop for StartClaim<'_> {
    fn drop(&mut self) {
        if !self.spent {
            self.parent.budget.starts.fetch_sub(1, Ordering::AcqRel);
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
    limit: Duration,
    pauses: Mutex<Pauses>,
    changed: Notify,
}

pub struct ApprovalWait<'a>(&'a ActiveClock);

impl Drop for ApprovalWait<'_> {
    fn drop(&mut self) {
        self.0.resume_at(Instant::now());
    }
}

impl ActiveClock {
    fn at(started: Instant, limit: Duration) -> Self {
        Self {
            started,
            limit,
            pauses: Mutex::new(Pauses::default()),
            changed: Notify::new(),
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
        drop(pauses);
        self.changed.notify_one();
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
        drop(pauses);
        self.changed.notify_one();
    }

    pub async fn expired(&self) {
        loop {
            let changed = self.changed.notified();
            let paused = self
                .pauses
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .depth
                > 0;
            if paused {
                changed.await;
                continue;
            }
            let remaining = self.limit.saturating_sub(self.elapsed());
            if remaining.is_zero() {
                return;
            }
            tokio::select! {
                () = tokio::time::sleep(remaining) => {},
                () = changed => {},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use bh_router::AgentRole;
    use tokio::time::Instant;

    use super::{ActiveClock, ChildSlots, RunBudget, RunContext};

    #[test]
    fn children_share_a_bounded_budget_without_consuming_all_parent_calls() {
        let budget = RunBudget::default();
        for _ in 0..64 {
            assert!(budget.charge(true));
        }
        assert!(!budget.charge(true));
        for _ in 0..936 {
            assert!(budget.charge(false));
        }
        assert!(!budget.charge(false));
        assert_eq!(budget.used(), (1000, 64));
    }

    #[test]
    fn concurrent_charges_never_exceed_the_total_or_child_limits() {
        let budget = Arc::new(RunBudget::default());
        std::thread::scope(|scope| {
            for index in 0..12 {
                let budget = Arc::clone(&budget);
                scope.spawn(move || {
                    for _ in 0..300 {
                        budget.charge(index % 2 == 0);
                    }
                });
            }
        });
        let (total, child) = budget.used();
        assert_eq!(total, 1000);
        assert!(child <= 64);
    }

    #[test]
    fn only_four_children_can_hold_application_slots() {
        let slots = ChildSlots::default();
        let first = slots.try_acquire().unwrap();
        let second = slots.try_acquire().unwrap();
        let third = slots.try_acquire().unwrap();
        let fourth = slots.try_acquire().unwrap();
        assert!(slots.try_acquire().is_none());
        drop(first);
        assert!(slots.try_acquire().is_some());
        drop((second, third, fourth));
    }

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
        for index in 2..=6 {
            parent
                .claim_start(AgentRole::Reviewer)
                .unwrap()
                .child(format!("child-{index}"), "call".to_owned());
        }
        assert!(parent.claim_start(AgentRole::Reviewer).is_err());
    }

    #[test]
    fn an_unused_start_claim_is_returned_to_the_turn() {
        let parent = RunContext::root("root".to_owned());
        for _ in 0..10 {
            drop(parent.claim_start(AgentRole::Reviewer).unwrap());
        }
        let claims: Vec<_> = (0..6)
            .map(|_| parent.claim_start(AgentRole::Reviewer).unwrap())
            .collect();
        assert!(parent.claim_start(AgentRole::Reviewer).is_err());
        drop(claims);
        assert!(parent.claim_start(AgentRole::Reviewer).is_ok());
    }

    #[test]
    fn child_iterations_and_tool_calls_have_local_caps() {
        let parent = RunContext::root("root".to_owned());
        let child = parent
            .claim_start(AgentRole::Tester)
            .unwrap()
            .child("child".to_owned(), "call".to_owned());
        for _ in 0..32 {
            assert!(child.charge_iteration());
        }
        assert!(!child.charge_iteration());
        for _ in 0..64 {
            assert!(child.charge_tool());
        }
        assert!(!child.charge_tool());
        assert!(parent.charge_tool());
        assert_eq!(parent.budget.used(), (65, 64));
    }

    #[tokio::test(start_paused = true)]
    async fn active_deadline_freezes_during_human_approval() {
        let context = RunContext::root("clock".to_owned());
        let waiting = context.clock.pause();
        tokio::time::advance(Duration::from_secs(600)).await;
        assert!(context.clock.elapsed() < Duration::from_secs(1));
        drop(waiting);
        tokio::time::advance(Duration::from_secs(179)).await;
        assert!(context.clock.elapsed() >= Duration::from_secs(179));
        assert!(
            tokio::time::timeout(Duration::ZERO, context.clock.expired())
                .await
                .is_err()
        );
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::time::timeout(Duration::from_millis(1), context.clock.expired())
            .await
            .unwrap();
    }

    #[test]
    fn approval_wait_does_not_consume_active_seconds() {
        let start = Instant::now();
        let clock = ActiveClock::at(start, Duration::from_secs(180));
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
