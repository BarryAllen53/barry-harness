mod capabilities;
mod error;
mod event;
pub mod http;
mod plain;
mod request;
mod retry;
mod secret;
mod sse;

use bh_types::ProviderKind;
use futures_util::{future::BoxFuture, stream::BoxStream};
use tokio_util::sync::CancellationToken;

pub use capabilities::{CacheCapabilities, CacheMode, ProviderCapabilities};
pub use error::{
    ProviderError, RateLimitInfo, SecretRedactor, TimeoutPhase, parse_retry_after, redact_secrets,
};
pub use event::{BlockKind, ProviderEvent};
pub use plain::{plain_system, plain_transcript};
pub use request::{
    Breakpoint, BreakpointAt, CachePlan, CacheTtl, ProviderRequest, ReasoningConfig,
    ReasoningDisplay, cache_key,
};
pub use retry::{RetryPolicy, retry};
pub use secret::ApiKey;
pub use sse::{SseDecoder, SseError, SseEvent};

pub type ProviderStream = BoxStream<'static, Result<ProviderEvent, ProviderError>>;

pub fn limit_unmetered_output(events: ProviderStream, tokens: u32) -> ProviderStream {
    use bh_types::{ContentBlock, StopReason, Usage};
    use futures_util::{StreamExt, stream};
    use std::collections::BTreeMap;

    let remaining = (tokens as usize).saturating_mul(3);
    let streamed = BTreeMap::<u32, usize>::new();
    let usage = Usage::default();
    stream::unfold(
        Some((Some(events), remaining, streamed, usage)),
        |state| async move {
            let (events, mut remaining, mut streamed, mut usage) = state?;
            let Some(mut events) = events else {
                return Some((
                    Ok(ProviderEvent::MessageStop {
                        stop_reason: StopReason::MaxTokens,
                        raw_stop: Some("estimated_output_limit".to_owned()),
                        usage,
                    }),
                    None,
                ));
            };
            let mut event = events.next().await?;
            let mut exceeded = false;
            match &mut event {
                Ok(ProviderEvent::TextDelta { index, text }) => {
                    if text.len() > remaining {
                        text.truncate(text.floor_char_boundary(remaining));
                        exceeded = true;
                    }
                    remaining -= text.len();
                    *streamed.entry(*index).or_default() += text.len();
                }
                Ok(ProviderEvent::BlockDone {
                    index,
                    block: ContentBlock::Text(block),
                }) => {
                    remaining =
                        remaining.saturating_add(streamed.remove(index).unwrap_or_default());
                    if block.text.len() > remaining {
                        block
                            .text
                            .truncate(block.text.floor_char_boundary(remaining));
                        exceeded = true;
                    }
                    remaining -= block.text.len();
                }
                Ok(ProviderEvent::UsageUpdate { usage: reported }) => usage = *reported,
                _ => {}
            }
            Some((
                event,
                Some(((!exceeded).then_some(events), remaining, streamed, usage)),
            ))
        },
    )
    .boxed()
}

#[tokio::test]
async fn unmetered_limits_preserve_unicode_and_count_completed_text_once() {
    use bh_types::{ContentBlock, StopReason, TextBlock};
    use futures_util::{StreamExt, stream};
    let input = stream::iter([
        Ok(ProviderEvent::TextDelta {
            index: 0,
            text: "abc".into(),
        }),
        Ok(ProviderEvent::BlockDone {
            index: 0,
            block: ContentBlock::Text(TextBlock { text: "abc".into() }),
        }),
        Ok(ProviderEvent::TextDelta {
            index: 1,
            text: "\u{e9}\u{1f389}".into(),
        }),
        Err(ProviderError::TruncatedStream),
    ])
    .boxed();
    let output = limit_unmetered_output(input, 2).collect::<Vec<_>>().await;
    assert_eq!(output.len(), 4);
    assert!(matches!(&output[2], Ok(ProviderEvent::TextDelta {text,..}) if text == "\u{e9}"));
    assert!(matches!(
        &output[3],
        Ok(ProviderEvent::MessageStop {
            stop_reason: StopReason::MaxTokens,
            ..
        })
    ));
}

pub struct SessionSlot<T>(std::sync::Arc<std::sync::Mutex<Option<(u64, T)>>>);

impl<T> Default for SessionSlot<T> {
    fn default() -> Self {
        Self(std::sync::Arc::default())
    }
}

impl<T> Clone for SessionSlot<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> SessionSlot<T> {
    pub fn take(&self, chain: Option<u64>) -> Option<T> {
        let id = chain?;
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_some_and(|(key, _)| *key == id) {
            return guard.take().map(|(_, value)| value);
        }
        None
    }

    pub fn save(&self, chain: Option<u64>, value: T) {
        if let Some(id) = chain {
            let old = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace((id, value));
            drop(old);
        }
    }
}

impl SessionSlot<String> {
    pub fn track(&self, chain: Option<u64>, events: ProviderStream) -> ProviderStream {
        use futures_util::StreamExt as _;
        if chain.is_none() {
            return events;
        }
        let slot = self.clone();
        let mut id = None;
        events
            .inspect(move |event| match event {
                Ok(ProviderEvent::MessageStart { id: value, .. }) if !value.is_empty() => {
                    id = Some(value.clone());
                }
                Ok(ProviderEvent::MessageStop { .. }) => {
                    if let Some(value) = id.take() {
                        slot.save(chain, value);
                    }
                }
                Err(_) => id = None,
                _ => {}
            })
            .boxed()
    }
}

pub trait Provider: Send + Sync {
    fn supports_isolated_review(&self) -> bool {
        false
    }

    fn warm_prefix(
        &self,
        _request: &ProviderRequest,
    ) -> Option<BoxFuture<'_, Result<bh_types::Usage, ProviderError>>> {
        None
    }

    fn kind(&self) -> ProviderKind;

    fn capabilities(&self, model: &str) -> ProviderCapabilities;

    fn stream(
        &self,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>>;
}

#[test]
fn a_completed_session_can_only_be_claimed_once_by_its_chain() {
    let slot = SessionSlot::default();
    slot.save(Some(7), "session");
    assert_eq!(slot.take(None), None);
    assert_eq!(slot.take(Some(8)), None);
    assert_eq!(slot.clone().take(Some(7)), Some("session"));
    assert_eq!(slot.take(Some(7)), None);
}
