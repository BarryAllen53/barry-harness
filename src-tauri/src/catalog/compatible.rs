use bh_provider::{ProviderError, RetryPolicy};
use bh_types::{ProviderGroup, ProviderSpec};
use tokio_util::sync::CancellationToken;

use super::{ModelInfo, compatible_efforts, listed_model_info, registry::Failure};

pub async fn models(
    spec: &ProviderSpec,
    key: Option<&str>,
    policy: &RetryPolicy,
) -> Result<Vec<ModelInfo>, Failure> {
    let never_cancelled = CancellationToken::new();
    let listed = match bh_provider::retry(policy, &never_cancelled, || {
        bh_compat::list_models(spec, key)
    })
    .await
    {
        Ok(listed) => listed,
        Err(error) if bh_compat::lists_no_models(&error) => Vec::new(),
        Err(error) => {
            tracing::warn!(
                provider = %spec.id,
                code = error.code().as_str(),
                "the model list failed"
            );
            return Err(failure(spec, key.is_some(), &error));
        }
    };
    let efforts = compatible_efforts(spec);
    Ok(listed
        .into_iter()
        .map(|model| listed_model_info(spec, &efforts, model))
        .collect())
}

fn failure(spec: &ProviderSpec, keyed: bool, error: &ProviderError) -> Failure {
    let name = &spec.name;
    let local = spec.group == ProviderGroup::Local;
    Failure::Failed(match error {
        ProviderError::Auth { message } => message.clone(),
        ProviderError::Http {
            status: 401 | 403, ..
        } if !keyed => format!("{name} needs an API key to list models. Add one in Settings."),
        ProviderError::Http {
            status: status @ (401 | 403),
            ..
        } => format!(
            "{name} did not accept the API key (status {status}). Check the key in Settings."
        ),
        ProviderError::Http { status, .. } if error.is_retryable() => {
            format!("{name} could not list models right now (status {status}).")
        }
        ProviderError::Http { status, .. } => {
            format!("{name} refused the model list request (status {status}).")
        }
        ProviderError::Transport { .. } | ProviderError::Timeout { .. } if local => {
            format!("Cannot reach the local {name} server. Start it, then retry.")
        }
        ProviderError::Transport { .. } => format!("{name} could not be reached to list models."),
        ProviderError::Timeout { .. } => {
            format!("{name} did not answer the model list request in time.")
        }
        ProviderError::Protocol { .. } => {
            format!("{name} answered the model list request in an unexpected form.")
        }
        ProviderError::InvalidRequest { .. } => {
            format!("The {name} model list address is not valid. Check the provider in Settings.")
        }
        _ => format!("{name} could not list models."),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bh_provider::RetryPolicy;
    use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};

    use super::models;
    use crate::catalog::{
        ModelInfo,
        disk::DiskCache,
        registry::{ListState, Listing, Registry, Target},
        scratch::Scratch,
        test_server::{Reply, Server, serve},
    };

    fn quick() -> RetryPolicy {
        RetryPolicy {
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(5),
            max_attempts: 3,
        }
    }

    fn spec(id: &str, base_url: &str, group: ProviderGroup) -> ProviderSpec {
        ProviderSpec {
            id: id.to_owned(),
            name: id.to_uppercase(),
            group,
            base_url: base_url.to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: if group == ProviderGroup::Local {
                AuthStyle::None
            } else {
                AuthStyle::Bearer
            },
            extra_headers: Vec::new(),
            models: ModelSource::Live {
                path: "/models".to_owned(),
                list_key: "data".to_owned(),
                id_key: "id".to_owned(),
                label_key: Some("name".to_owned()),
            },
            static_models: vec!["typed-model".to_owned()],
            models_dev_key: None,
            reasoning: ReasoningStyle::None,
            reasoning_delta_fields: Vec::new(),
            credential_key: id.to_owned(),
            env_var: None,
            send_version: false,
            context_window: None,
            max_output: None,
            routes: Vec::new(),
            models_url: None,
            filter_models_by_protocol: false,
            session_header: None,
            notes_url: None,
        }
    }

    fn target(spec: &ProviderSpec, account: &str) -> Target {
        Target {
            provider: spec.id.clone(),
            name: spec.name.clone(),
            account: Some(account.to_owned()),
        }
    }

    async fn list_into(
        registry: &Registry,
        target: &Target,
        spec: &ProviderSpec,
        key: Option<&str>,
    ) -> bool {
        let Some(claim) = registry.claim(target) else {
            return false;
        };
        let account = target.account.clone();
        registry
            .refresh(target, claim, async {
                let models = models(spec, key, &quick()).await?;
                let notice = models
                    .is_empty()
                    .then(|| format!("{} lists no models.", spec.name));
                Ok(Listing {
                    models,
                    account,
                    notice,
                })
            })
            .await
    }

    async fn listing(models: &'static str) -> Server {
        serve(move |_| Reply {
            status: 200,
            body: models.to_owned(),
        })
        .await
    }

    async fn status(code: u16) -> Server {
        serve(move |_| Reply {
            status: code,
            body: r#"{"error":"no"}"#.to_owned(),
        })
        .await
    }

    fn ids(models: &[ModelInfo]) -> Vec<&str> {
        models.iter().map(|model| model.id.as_str()).collect()
    }

    #[tokio::test]
    async fn a_failing_list_with_nothing_saved_is_empty_with_an_error_after_bounded_retries() {
        let scratch = Scratch::new("compatible-outage");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let server = status(503).await;
        let groq = spec("groq", &server.base, ProviderGroup::Gateway);
        let target = target(&groq, "print-a");
        assert!(list_into(&registry, &target, &groq, Some("gsk_secret")).await);
        let view = registry.view(&target);
        assert_eq!(view.status.state, ListState::Error);
        assert_eq!(view.models, Vec::<ModelInfo>::new());
        let message = view.status.message.unwrap();
        assert!(message.contains("503"), "{message}");
        assert!(!message.contains("gsk_secret"));
        assert!(!message.contains(&server.base));
        assert_eq!(server.hits_on("/models"), 3);
    }

    #[tokio::test]
    async fn a_refused_key_is_not_retried_and_says_to_check_the_key() {
        let scratch = Scratch::new("compatible-refused");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        for code in [401, 403] {
            let server = status(code).await;
            let groq = spec("groq", &server.base, ProviderGroup::Gateway);
            let target = target(&groq, &format!("print-{code}"));
            list_into(&registry, &target, &groq, Some("gsk_secret")).await;
            let view = registry.view(&target);
            assert_eq!(view.status.state, ListState::Error);
            assert!(
                view.status
                    .message
                    .as_deref()
                    .is_some_and(|message| message.contains("did not accept the API key"))
            );
            assert_eq!(server.hits_on("/models"), 1);
        }
        let server = status(401).await;
        let keyless = spec("groq", &server.base, ProviderGroup::Gateway);
        let target = target(&keyless, "print-none");
        list_into(&registry, &target, &keyless, None).await;
        assert!(
            registry
                .view(&target)
                .status
                .message
                .is_some_and(|message| message.contains("needs an API key"))
        );
    }

    #[tokio::test]
    async fn a_listed_provider_is_saved_and_shown_stale_after_a_restart_and_a_failure() {
        let scratch = Scratch::new("compatible-restart");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        let server = listing(r#"{"data":[{"id":"llama-4-scout","name":"Llama 4 Scout"}]}"#).await;
        let groq = spec("groq", &server.base, ProviderGroup::Gateway);
        let target = target(&groq, "print-a");
        list_into(&registry, &target, &groq, Some("gsk_secret")).await;
        assert_eq!(registry.view(&target).status.state, ListState::Ok);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("groq:print-a"));
        assert!(!saved.contains("gsk_secret"));
        assert!(!saved.contains("typed-model"));

        let restarted = Registry::new(DiskCache::new(path));
        let seeded = restarted.view(&target);
        assert_eq!(seeded.status.state, ListState::Stale);
        assert_eq!(ids(&seeded.models), ["llama-4-scout"]);
        assert_eq!(seeded.models[0].provider_name, "GROQ");
        assert_eq!(seeded.models[0].group, "gateway");
        assert_eq!(seeded.models[0].family, "Llama");
        assert!(seeded.models[0].stale);

        let down = status(500).await;
        let failing = spec("groq", &down.base, ProviderGroup::Gateway);
        list_into(&restarted, &target, &failing, Some("gsk_secret")).await;
        let offline = restarted.view(&target);
        assert_eq!(offline.status.state, ListState::Stale);
        assert_eq!(ids(&offline.models), ["llama-4-scout"]);
        assert!(offline.status.message.is_some());
    }

    #[tokio::test]
    async fn each_provider_and_key_keeps_its_own_saved_list() {
        let scratch = Scratch::new("compatible-separate");
        let path = scratch.cache_file();
        let registry = Registry::new(DiskCache::new(path.clone()));
        let first = listing(r#"{"data":[{"id":"llama-4-scout"}]}"#).await;
        let second = listing(r#"{"data":[{"id":"mistral-large"}]}"#).await;
        let groq = spec("groq", &first.base, ProviderGroup::Gateway);
        let mistral = spec("mistral", &second.base, ProviderGroup::Gateway);
        list_into(&registry, &target(&groq, "print-a"), &groq, Some("gsk_a")).await;
        list_into(
            &registry,
            &target(&mistral, "print-b"),
            &mistral,
            Some("key-b"),
        )
        .await;

        let restarted = Registry::new(DiskCache::new(path));
        assert_eq!(
            ids(&restarted.view(&target(&groq, "print-a")).models),
            ["llama-4-scout"]
        );
        assert_eq!(
            ids(&restarted.view(&target(&mistral, "print-b")).models),
            ["mistral-large"]
        );
        let other_key = restarted.view(&target(&groq, "print-c"));
        assert_eq!(other_key.status.state, ListState::Loading);
        assert_eq!(other_key.models, Vec::<ModelInfo>::new());
    }

    #[tokio::test]
    async fn an_empty_list_shows_no_models_and_says_why() {
        let scratch = Scratch::new("compatible-empty");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let server = listing(r#"{"data":[]}"#).await;
        let groq = spec("groq", &server.base, ProviderGroup::Gateway);
        let target = target(&groq, "print-a");
        list_into(&registry, &target, &groq, Some("gsk_a")).await;
        let view = registry.view(&target);
        assert_eq!(view.status.state, ListState::Error);
        assert_eq!(view.models, Vec::<ModelInfo>::new());
        assert_eq!(
            view.status.message.as_deref(),
            Some("GROQ lists no models.")
        );
        assert_eq!(server.hits_on("/models"), 1);
    }

    #[tokio::test]
    async fn a_static_source_with_no_typed_ids_lists_nothing_and_says_so() {
        let scratch = Scratch::new("compatible-static-empty");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let mut empty = spec("typed", "http://127.0.0.1:9/v1", ProviderGroup::Local);
        empty.models = ModelSource::Static;
        empty.static_models = Vec::new();
        let target = target(&empty, "print-static");
        list_into(&registry, &target, &empty, None).await;
        let view = registry.view(&target);
        assert_eq!(view.status.state, ListState::Error);
        assert_eq!(view.models, Vec::<ModelInfo>::new());
        assert_eq!(
            view.status.message.as_deref(),
            Some("TYPED lists no models.")
        );
    }

    #[tokio::test]
    async fn a_local_server_that_is_not_running_says_so_and_lists_nothing() {
        let scratch = Scratch::new("compatible-local");
        let registry = Registry::new(DiskCache::new(scratch.cache_file()));
        let reserved_without_listening = tokio::net::TcpSocket::new_v4().unwrap();
        reserved_without_listening
            .bind(([127, 0, 0, 1], 0).into())
            .unwrap();
        let base = format!(
            "http://{}/v1",
            reserved_without_listening.local_addr().unwrap()
        );
        let ollama = spec("ollama", &base, ProviderGroup::Local);
        let target = target(&ollama, "print-local");
        list_into(&registry, &target, &ollama, None).await;
        let view = registry.view(&target);
        assert_eq!(view.status.state, ListState::Error);
        assert_eq!(view.models, Vec::<ModelInfo>::new());
        assert!(
            view.status
                .message
                .is_some_and(|message| message.contains("Cannot reach the local OLLAMA server"))
        );
    }

    #[tokio::test]
    async fn a_static_source_lists_its_typed_ids() {
        let mut typed = spec("typed", "http://127.0.0.1:9/v1", ProviderGroup::Local);
        typed.models = ModelSource::Static;
        let listed = models(&typed, None, &quick()).await.unwrap();
        assert_eq!(ids(&listed), ["typed-model"]);
        assert_eq!(listed[0].provider_name, "TYPED");
    }
}
