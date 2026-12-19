use std::time::Duration;

use bh_types::ipc::ErrorEnvelope;
use leptos::{prelude::*, task::spawn_local};

use crate::ipc;

const RELOAD_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
pub struct Catalog {
    pub models: RwSignal<Vec<ipc::ModelInfo>>,
    pub states: RwSignal<Vec<ipc::ProviderStatus>>,
    pub codex_revision: RwSignal<u64>,
    pub retrying: RwSignal<bool>,
    generation: StoredValue<u64>,
    scheduled: StoredValue<bool>,
    running: StoredValue<bool>,
    queued: StoredValue<bool>,
}

impl Catalog {
    pub fn new() -> Self {
        Self {
            models: RwSignal::new(Vec::new()),
            states: RwSignal::new(Vec::new()),
            codex_revision: RwSignal::new(0),
            retrying: RwSignal::new(false),
            generation: StoredValue::new(0),
            scheduled: StoredValue::new(false),
            running: StoredValue::new(false),
            queued: StoredValue::new(false),
        }
    }

    pub fn reload(self) {
        if self.scheduled.get_value() {
            return;
        }
        self.scheduled.set_value(true);
        set_timeout(
            move || {
                self.scheduled.set_value(false);
                self.drain();
            },
            RELOAD_DELAY,
        );
    }

    pub fn codex_changed(self) {
        self.codex_revision
            .update(|revision| *revision = revision.wrapping_add(1));
        if self.retrying.get_untracked() {
            self.reload();
        } else {
            self.retry(Some("codex".to_owned()));
        }
    }

    pub fn retry(self, provider: Option<String>) {
        if self.retrying.get_untracked() {
            return;
        }
        self.retrying.set(true);
        spawn_local(async move {
            let ticket = self.next_ticket();
            let models = ipc::models_refresh(provider.as_deref()).await;
            self.settle(ticket, models).await;
            self.retrying.set(false);
        });
    }

    pub fn follow_changes(self) {
        StoredValue::new_local(ipc::listen_models_changed(move || self.reload()));
    }

    pub fn state_of(self, provider: &str) -> Option<ipc::ProviderStatus> {
        self.states.with(|list| {
            list.iter()
                .find(|status| status.provider == provider)
                .cloned()
        })
    }

    fn drain(self) {
        if self.running.get_value() {
            self.queued.set_value(true);
            return;
        }
        self.running.set_value(true);
        spawn_local(async move {
            loop {
                self.queued.set_value(false);
                let ticket = self.next_ticket();
                let models = ipc::models_list().await;
                self.settle(ticket, models).await;
                if !self.queued.get_value() {
                    break;
                }
            }
            self.running.set_value(false);
        });
    }

    fn next_ticket(self) -> u64 {
        self.generation.update_value(|current| *current += 1);
        self.generation.get_value()
    }

    async fn settle(self, ticket: u64, models: Result<Vec<ipc::ModelInfo>, ErrorEnvelope>) {
        let states = ipc::provider_status().await;
        if self.generation.get_value() != ticket {
            return;
        }
        match models {
            Ok(list) => self.models.set(list),
            Err(error) => report_warn!("models could not be listed: {}", error.message),
        }
        match states {
            Ok(list) => self.states.set(list),
            Err(error) => report_warn!("provider status unavailable: {}", error.message),
        }
    }
}
