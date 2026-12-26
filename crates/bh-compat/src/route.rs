use std::sync::Arc;

use bh_provider::{Provider, ProviderCapabilities, ProviderError, ProviderRequest, ProviderStream};
use bh_types::{Protocol, ProviderKind};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

pub(crate) struct CatalogProvider {
    pub fallback: Arc<dyn Provider>,
    pub spec: bh_types::ProviderSpec,
    pub key: Option<bh_provider::ApiKey>,
    pub session: Option<String>,
    pub cache_hints: bool,
}

impl Provider for CatalogProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Compatible
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        self.fallback.capabilities(model)
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        Box::pin(async move {
            let key = self.key.as_ref().map(bh_provider::ApiKey::expose);
            let models = tokio::select! {
                () = cancel.cancelled() => return Err(ProviderError::Cancelled),
                listing = crate::list_models(&self.spec, key) => listing?,
            };
            let model = models
                .iter()
                .find(|model| model.id == request.model)
                .ok_or_else(|| ProviderError::InvalidRequest {
                    reason: "The requested model is not in the current provider catalog."
                        .to_owned(),
                })?;
            let provider = crate::build_for_model(
                &self.spec,
                key,
                self.session.as_deref(),
                self.cache_hints,
                Some(model.api.as_deref().unwrap_or("chat-completions")),
                model.tools,
                &model
                    .efforts
                    .iter()
                    .filter_map(|level| bh_types::Effort::from_name(level))
                    .collect::<Vec<_>>(),
            )?;
            provider.stream(request, cancel).await
        })
    }
}

pub(crate) struct TextToolProvider {
    pub inner: Arc<dyn Provider>,
}

impl Provider for TextToolProvider {
    fn supports_isolated_review(&self) -> bool {
        self.inner.supports_isolated_review()
    }

    fn warm_prefix(
        &self,
        request: &ProviderRequest,
    ) -> Option<BoxFuture<'_, Result<bh_types::Usage, ProviderError>>> {
        if request.tools.is_empty() {
            self.inner.warm_prefix(request)
        } else {
            None
        }
    }

    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        let mut capabilities = self.inner.capabilities(model);
        capabilities.tools = false;
        capabilities.parallel_tool_calls = false;
        capabilities.streaming_tool_args = false;
        capabilities
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        if !request.tools.is_empty() {
            return Box::pin(async {
                Err(ProviderError::InvalidRequest {
                    reason: "This model does not support native tool calls.".to_owned(),
                })
            });
        }
        self.inner.stream(request, cancel)
    }
}

pub(crate) fn protocol_for_api(api: &str) -> Option<Protocol> {
    match api {
        "chat-completions" => Some(Protocol::OpenAiChat),
        "responses" => Some(Protocol::OpenAiResponses),
        "messages" => Some(Protocol::AnthropicMessages),
        _ => None,
    }
}
