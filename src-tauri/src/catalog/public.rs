use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bh_provider::RetryPolicy;
use serde_json::Value;
use tokio::sync::Mutex;

use super::{ModelInfo, fetch};

const FRESH_FOR: Duration = Duration::from_secs(3_600);
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(60);
const BODY_LIMIT: usize = 32 * 1024 * 1024;
const SINGLE_ATTEMPT: RetryPolicy = RetryPolicy {
    base_delay: Duration::ZERO,
    max_delay: Duration::ZERO,
    max_attempts: 1,
};

#[derive(Default)]
struct Held {
    catalog: Option<(Instant, Arc<Value>)>,
    failed_at: Option<Instant>,
}

pub struct PublicCatalog {
    url: String,
    held: Mutex<Held>,
}

impl PublicCatalog {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            held: Mutex::new(Held::default()),
        }
    }

    pub async fn get(&self) -> Option<Arc<Value>> {
        let mut held = self.held.lock().await;
        let kept = held
            .catalog
            .as_ref()
            .map(|(_, catalog)| Arc::clone(catalog));
        let fresh = held
            .catalog
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < FRESH_FOR);
        let resting = held
            .failed_at
            .is_some_and(|at| at.elapsed() < RETRY_AFTER_FAILURE);
        if fresh || resting {
            return kept;
        }
        match self.download().await {
            Ok(catalog) => {
                let catalog = Arc::new(catalog);
                held.catalog = Some((Instant::now(), Arc::clone(&catalog)));
                held.failed_at = None;
                Some(catalog)
            }
            Err(error) => {
                tracing::warn!(?error, "the public model catalog could not be read");
                held.failed_at = Some(Instant::now());
                kept
            }
        }
    }

    async fn download(&self) -> Result<Value, fetch::ListError> {
        let client = fetch::client(&self.url)?;
        let url = reqwest::Url::parse(&self.url).map_err(|_| fetch::ListError::BadAddress)?;
        fetch::json("models.dev", &SINGLE_ATTEMPT, BODY_LIMIT, || {
            Ok(client.get(url.clone()))
        })
        .await
    }
}

fn entry<'catalog>(catalog: &'catalog Value, dev_key: &str, id: &str) -> Option<&'catalog Value> {
    catalog.get(dev_key)?.get("models")?.get(id)
}

pub fn drop_deprecated(models: &mut Vec<ModelInfo>, catalog: &Value, dev_key: &str) {
    models.retain(|model| {
        entry(catalog, dev_key, &model.id)
            .and_then(|entry| entry.get("status"))
            .and_then(Value::as_str)
            != Some("deprecated")
    });
}

pub fn enrich(models: &mut [ModelInfo], catalog: &Value, dev_key: &str) {
    for model in models {
        let Some(entry) = entry(catalog, dev_key, &model.id) else {
            continue;
        };
        if model.label == model.id
            && let Some(name) = entry.get("name").and_then(Value::as_str)
        {
            name.clone_into(&mut model.label);
        }
        let limit = entry.get("limit");
        if model.context_window.is_none() {
            model.context_window = limit.and_then(|limit| fetch::number(limit, "context"));
        }
        if model.max_output.is_none() {
            model.max_output = limit.and_then(|limit| fetch::number(limit, "output"));
        }
    }
}
