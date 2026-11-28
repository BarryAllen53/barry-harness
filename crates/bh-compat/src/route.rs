use std::sync::Arc;

use bh_provider::{Provider, ProviderCapabilities, ProviderError, ProviderRequest, ProviderStream};
use bh_types::{Protocol, ProviderKind};
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

pub(crate) struct Routed {
    provider_id: String,
    routes: Vec<(String, Arc<dyn Provider>)>,
    fallback: Arc<dyn Provider>,
}

impl Routed {
    pub(crate) fn new(
        provider_id: String,
        routes: Vec<(String, Arc<dyn Provider>)>,
        fallback: Arc<dyn Provider>,
    ) -> Self {
        Self {
            provider_id,
            routes,
            fallback,
        }
    }

    fn chosen(&self, model: &str) -> Arc<dyn Provider> {
        let api = crate::models::api_for(&self.provider_id, model);
        api.and_then(|api| {
            self.routes
                .iter()
                .find(|(name, _)| name == &api)
                .map(|(_, provider)| Arc::clone(provider))
        })
        .unwrap_or_else(|| Arc::clone(&self.fallback))
    }
}

impl Provider for Routed {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Compatible
    }

    fn capabilities(&self, model: &str) -> ProviderCapabilities {
        self.chosen(model).capabilities(model)
    }

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
        let provider = self.chosen(&request.model);
        Box::pin(async move { provider.stream(request, cancel).await })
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
