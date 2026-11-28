use std::time::Duration;

use bh_provider::{
    ProviderError,
    http::{bearer_header, client_builder, read_limited, sensitive_header, validate_base_url},
};
use bh_types::{AuthStyle, ModelSource, ProviderSpec};
use reqwest::{
    Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};

const CLIENT_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_LIMIT: usize = 4 * 1024 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedModel {
    pub id: String,
    pub label: String,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    pub efforts: Vec<String>,
}

pub async fn list_models(
    spec: &ProviderSpec,
    key: Option<&str>,
) -> Result<Vec<ListedModel>, ProviderError> {
    spec.validate()
        .map_err(|error| ProviderError::InvalidRequest {
            reason: error.to_string(),
        })?;
    let ModelSource::Live {
        path,
        list_key,
        id_key,
        label_key,
    } = &spec.models
    else {
        return Ok(static_models(spec));
    };
    let Some(url) = models_url(&spec.base_url, path) else {
        tracing::warn!(provider = %spec.id, "the model list URL cannot be built");
        return Ok(static_models(spec));
    };
    let Ok(client) = client_builder(&url, CONNECT_TIMEOUT)
        .timeout(CLIENT_TIMEOUT)
        .build()
    else {
        tracing::warn!(provider = %spec.id, "the model list client could not start");
        return Ok(static_models(spec));
    };
    let request = client.get(url).headers(headers(spec, key));
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(
                provider = %spec.id,
                error = %error.without_url(),
                "the model list request failed"
            );
            return Ok(static_models(spec));
        }
    };
    if !response.status().is_success() {
        tracing::warn!(
            provider = %spec.id,
            status = %response.status(),
            "the model list request was refused"
        );
        return Ok(static_models(spec));
    }
    let body = read_limited(response, BODY_LIMIT, BODY_TIMEOUT).await;
    let parsed = parse(&body, list_key, id_key, label_key.as_deref());
    if parsed.is_empty() {
        tracing::warn!(provider = %spec.id, "the model list was empty");
        return Ok(static_models(spec));
    }
    Ok(parsed)
}

fn models_url(base_url: &str, path: &str) -> Option<Url> {
    let base = validate_base_url(base_url).ok()?;
    Url::parse(&format!("{}{path}", base.as_str().trim_end_matches('/'))).ok()
}

fn headers(spec: &ProviderSpec, key: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    match &spec.auth {
        AuthStyle::Bearer => {
            if let Some(key) = key
                && let Ok(header) = bearer_header(key)
            {
                headers.insert(reqwest::header::AUTHORIZATION, header);
            }
        }
        AuthStyle::Header { name } => {
            if let (Some(key), Ok(name)) = (key, HeaderName::from_bytes(name.as_bytes()))
                && let Ok(header) = sensitive_header(key)
            {
                headers.insert(name, header);
            }
        }
        AuthStyle::XApiKey => {
            if let Some(key) = key
                && let Ok(header) = sensitive_header(key)
            {
                headers.insert(HeaderName::from_static("x-api-key"), header);
            }
        }
        AuthStyle::None => {}
    }
    if spec.send_version {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static(bh_anthropic::ANTHROPIC_VERSION),
        );
    }
    for (name, value) in &spec.extra_headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    }
    headers
}

fn parse(body: &[u8], list_key: &str, id_key: &str, label_key: Option<&str>) -> Vec<ListedModel> {
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(items) = body.get(list_key).and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item.get(id_key)?.as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let label = label_key
                .and_then(|key| item.get(key))
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| id.to_owned(), str::to_owned);
            Some(ListedModel {
                id: id.to_owned(),
                label,
                context_window: number(
                    item,
                    &["context_window", "context_length", "max_context_length"],
                )
                .or_else(|| nested_number(item, "limit", "context")),
                max_output: number(item, &["max_output_tokens", "max_completion_tokens"])
                    .or_else(|| nested_number(item, "limit", "output"))
                    .or_else(|| nested_number(item, "top_provider", "max_completion_tokens")),
                efforts: efforts_of(item),
            })
        })
        .collect()
}

fn static_models(spec: &ProviderSpec) -> Vec<ListedModel> {
    spec.fallback_models
        .iter()
        .map(|id| ListedModel {
            id: id.clone(),
            label: id.clone(),
            context_window: spec.context_window,
            max_output: spec.max_output,
            efforts: Vec::new(),
        })
        .collect()
}

fn number(item: &serde_json::Value, names: &[&str]) -> Option<u32> {
    names
        .iter()
        .find_map(|name| item.get(name))
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn nested_number(item: &serde_json::Value, object: &str, field: &str) -> Option<u32> {
    item.get(object)?
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

const KNOWN_EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn efforts_of(item: &serde_json::Value) -> Vec<String> {
    let listed = item
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("reasoning"))
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(serde_json::Value::as_array);
    let Some(listed) = listed else {
        return Vec::new();
    };
    listed
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_ascii_lowercase)
        .filter(|effort| KNOWN_EFFORTS.contains(&effort.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bh_types::{AuthStyle, ModelSource, Protocol, ProviderGroup, ProviderSpec, ReasoningStyle};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::{ListedModel, list_models};

    fn spec(base_url: &str, models: ModelSource, fallback: &[&str]) -> ProviderSpec {
        ProviderSpec {
            id: "example".to_owned(),
            name: "Example".to_owned(),
            group: ProviderGroup::Gateway,
            base_url: base_url.to_owned(),
            protocol: Protocol::OpenAiChat,
            auth: AuthStyle::Bearer,
            extra_headers: Vec::new(),
            models,
            fallback_models: fallback.iter().map(|id| (*id).to_owned()).collect(),
            models_dev_key: None,
            reasoning: ReasoningStyle::None,
            reasoning_delta_fields: Vec::new(),
            credential_key: "example".to_owned(),
            env_var: None,
            send_version: false,
            context_window: None,
            max_output: None,
            session_header: None,
            notes_url: None,
        }
    }

    fn live() -> ModelSource {
        ModelSource::Live {
            path: "/models".to_owned(),
            list_key: "data".to_owned(),
            id_key: "id".to_owned(),
            label_key: Some("name".to_owned()),
        }
    }

    async fn serve(response: &'static str) -> String {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 1024];
            let _ = socket.read(&mut buffer).await;
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });
        base
    }

    #[tokio::test]
    async fn a_live_list_is_read_from_the_spec_keys() {
        let base = serve(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 55\r\n\r\n{\"data\":[{\"id\":\"a-model\",\"name\":\"A Model\"}]}",
        )
        .await;
        let listed = list_models(&spec(&base, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("a live list is read");
        assert_eq!(
            listed,
            [ListedModel {
                id: "a-model".to_owned(),
                label: "A Model".to_owned(),
                context_window: None,
                max_output: None,
                efforts: Vec::new(),
            }]
        );
    }

    #[tokio::test]
    async fn a_refused_or_unreadable_list_falls_back_to_the_static_models() {
        let refused =
            serve("HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\n\r\n").await;
        let listed = list_models(&spec(&refused, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("a refused list falls back");
        assert_eq!(listed[0].id, "fallback");
        let html = serve(
            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 13\r\n\r\n<html></html>",
        )
        .await;
        let listed = list_models(&spec(&html, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("an unreadable body falls back");
        assert_eq!(listed[0].id, "fallback");
    }

    #[test]
    fn limits_and_efforts_are_read_from_the_list_entry() {
        let body = serde_json::json!({
            "data": [
                {
                    "id": "glm-5.3",
                    "name": "GLM-5.3",
                    "limit": { "context": 1_000_000, "output": 131_072 },
                    "capabilities": { "reasoning": { "effort": ["low", "high", "max"] } }
                },
                {
                    "id": "plain",
                    "limit": { "context": 200_000 },
                    "max_output_tokens": 8192
                }
            ]
        });
        let listed = super::parse(
            &serde_json::to_vec(&body).unwrap(),
            "data",
            "id",
            Some("name"),
        );
        assert_eq!(listed[0].context_window, Some(1_000_000));
        assert_eq!(listed[0].max_output, Some(131_072));
        assert_eq!(listed[0].efforts, ["low", "high", "max"]);
        assert_eq!(listed[1].context_window, Some(200_000));
        assert_eq!(listed[1].max_output, Some(8_192));
        assert_eq!(listed[1].efforts, Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_static_source_never_opens_a_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let listed = list_models(&spec(&base, ModelSource::Static, &["only-model"]), None)
            .await
            .expect("a static list is returned");
        assert_eq!(listed[0].id, "only-model");
        let reached = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
        assert!(reached.is_err(), "a request reached the server");
    }

    #[tokio::test]
    async fn an_unreachable_host_falls_back() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let listed = list_models(&spec(&base, live(), &["fallback"]), Some("sk-1"))
            .await
            .expect("an unreachable host falls back");
        assert_eq!(listed[0].id, "fallback");
    }
}
