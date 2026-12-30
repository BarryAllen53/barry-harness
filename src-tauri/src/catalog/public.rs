use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use bh_provider::RetryPolicy;
use bh_types::{Price, Rates};
use serde_json::Value;
use tokio::sync::Notify;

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
    downloading: bool,
}

impl Held {
    fn due(&self) -> bool {
        let fresh = self
            .catalog
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < FRESH_FOR);
        let resting = self
            .failed_at
            .is_some_and(|at| at.elapsed() < RETRY_AFTER_FAILURE);
        !fresh && !resting && !self.downloading
    }

    fn kept(&self) -> Option<Arc<Value>> {
        self.catalog
            .as_ref()
            .map(|(_, catalog)| Arc::clone(catalog))
    }
}

pub struct PublicCatalog {
    url: Arc<str>,
    held: Arc<Mutex<Held>>,
    arrived: Arc<Notify>,
}

impl PublicCatalog {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: Arc::from(url.into()),
            held: Arc::new(Mutex::new(Held::default())),
            arrived: Arc::new(Notify::new()),
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn warm(&self) {
        let mut held = self.held();
        if !held.due() {
            return;
        }
        held.downloading = true;
        drop(held);
        let url = Arc::clone(&self.url);
        let shared = Arc::clone(&self.held);
        let arrived = Arc::clone(&self.arrived);
        tokio::spawn(async move {
            let outcome = download(&url).await;
            let mut held = shared.lock().unwrap_or_else(PoisonError::into_inner);
            held.downloading = false;
            match outcome {
                Ok(catalog) => {
                    held.catalog = Some((Instant::now(), Arc::new(catalog)));
                    held.failed_at = None;
                }
                Err(error) => {
                    tracing::warn!(?error, "the public model catalog could not be read");
                    held.failed_at = Some(Instant::now());
                }
            }
            drop(held);
            arrived.notify_waiters();
        });
    }

    pub fn price(&self, dev_key: &str, model: &str) -> Option<Price> {
        let catalog = self.held().kept()?;
        entry(&catalog, dev_key, model)?.get("cost").and_then(price)
    }

    pub async fn get(&self, patience: Duration) -> Option<Arc<Value>> {
        let arrival = self.arrived.notified();
        tokio::pin!(arrival);
        arrival.as_mut().enable();
        self.warm();
        {
            let held = self.held();
            if held.catalog.is_some() || !held.downloading {
                return held.kept();
            }
        }
        if tokio::time::timeout(patience, arrival).await.is_err() {
            tracing::info!("the public model catalog is still downloading, listing without it");
        }
        self.held().kept()
    }
}

async fn download(url: &str) -> Result<Value, fetch::ListError> {
    let client = fetch::client(url)?;
    let url = reqwest::Url::parse(url).map_err(|_| fetch::ListError::BadAddress)?;
    fetch::json("models.dev", &SINGLE_ATTEMPT, BODY_LIMIT, || {
        Ok(client.get(url.clone()))
    })
    .await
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
        if model.price.is_none() {
            model.price = entry.get("cost").and_then(price);
        }
        if model.tools.is_none() {
            model.tools = entry.get("tool_call").and_then(Value::as_bool);
        }
        if model.vision.is_none() {
            model.vision = entry
                .get("attachment")
                .and_then(Value::as_bool)
                .or_else(|| {
                    entry
                        .get("modalities")
                        .and_then(|value| value.get("input"))
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .any(|kind| kind == "image" || kind.starts_with("image/"))
                        })
                });
        }
    }
}

fn price(cost: &Value) -> Option<Price> {
    Some(Price {
        base: rates(cost)?,
        long: cost.get("context_over_200k").and_then(rates),
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rates(cost: &Value) -> Option<Rates> {
    let rate = |key: &str| {
        cost.get(key)
            .and_then(Value::as_f64)
            .filter(|rate| (0.0..=100_000.0).contains(rate))
            .map(|rate| (rate * 1_000_000.0).round() as u64)
    };
    let input = rate("input")?;
    Some(Rates {
        input,
        output: rate("output")?,
        cache_read: rate("cache_read").unwrap_or(input),
        cache_write: rate("cache_write").unwrap_or(input),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn prices_are_read_and_missing_cache_rates_count_as_input() {
        let price = super::price(&json!({
            "input": 1.5, "output": 7.5, "cache_read": 0.15,
            "context_over_200k": { "input": 3, "output": 15 }
        }))
        .unwrap();
        assert_eq!(price.base.input, 1_500_000);
        assert_eq!(price.base.cache_read, 150_000);
        assert_eq!(price.base.cache_write, 1_500_000);
        assert_eq!(price.long.unwrap().output, 15_000_000);
        for odd in [
            json!({}),
            json!({"input": -1, "output": 2}),
            json!({"input": 1}),
        ] {
            assert!(super::price(&odd).is_none(), "{odd}");
        }
    }

    use crate::catalog::ModelInfo;

    fn model(id: &str, tools: Option<bool>) -> ModelInfo {
        ModelInfo {
            provider: "groq".to_owned(),
            provider_name: "Groq".to_owned(),
            group: "gateway".to_owned(),
            family: "Other".to_owned(),
            id: id.to_owned(),
            label: id.to_owned(),
            efforts: Vec::new(),
            context_window: None,
            max_output: None,
            free: false,
            note: None,
            stale: false,
            tools,
            vision: None,
            price: None,
            api: None,
        }
    }

    #[test]
    fn a_public_entry_fills_the_tool_flag_only_when_the_model_has_none() {
        let catalog = json!({
            "groq": {
                "models": {
                    "with-tools": {"name": "With Tools", "tool_call": true},
                    "without-tools": {"name": "Plain", "tool_call": false},
                    "silent": {"name": "Silent"}
                }
            }
        });
        let mut models = vec![
            model("with-tools", None),
            model("without-tools", None),
            model("silent", None),
            model("with-tools", Some(false)),
        ];
        super::enrich(&mut models, &catalog, "groq");
        assert_eq!(models[0].tools, Some(true));
        assert_eq!(models[1].tools, Some(false));
        assert_eq!(models[2].tools, None);
        assert_eq!(
            models[3].tools,
            Some(false),
            "a flag the provider published is not replaced"
        );
    }
}
