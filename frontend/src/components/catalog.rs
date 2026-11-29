use leptos::{logging, prelude::*, task::spawn_local};

use crate::ipc;

#[derive(Clone, Copy)]
pub struct Catalog {
    pub models: RwSignal<Vec<ipc::ModelInfo>>,
    pub states: RwSignal<Vec<ipc::ProviderStatus>>,
    pub retrying: RwSignal<bool>,
}

impl Catalog {
    pub fn new() -> Self {
        Self {
            models: RwSignal::new(Vec::new()),
            states: RwSignal::new(Vec::new()),
            retrying: RwSignal::new(false),
        }
    }

    pub fn reload(self) {
        spawn_local(async move {
            match ipc::models_list().await {
                Ok(list) => self.models.set(list),
                Err(error) => logging::warn!("models could not be listed: {}", error.message),
            }
            self.load_states().await;
        });
    }

    pub fn retry(self, provider: Option<String>) {
        if self.retrying.get_untracked() {
            return;
        }
        self.retrying.set(true);
        spawn_local(async move {
            match ipc::models_refresh(provider.as_deref()).await {
                Ok(list) => self.models.set(list),
                Err(error) => logging::warn!("models could not be refreshed: {}", error.message),
            }
            self.load_states().await;
            self.retrying.set(false);
        });
    }

    pub fn follow_changes(self) {
        ipc::listen_models_changed(move || self.reload());
    }

    pub fn state_of(self, provider: &str) -> Option<ipc::ProviderStatus> {
        self.states.with(|list| {
            list.iter()
                .find(|status| status.provider == provider)
                .cloned()
        })
    }

    async fn load_states(self) {
        match ipc::provider_status().await {
            Ok(list) => self.states.set(list),
            Err(error) => logging::warn!("provider status unavailable: {}", error.message),
        }
    }
}
