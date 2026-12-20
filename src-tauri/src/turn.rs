use std::{collections::BTreeMap, sync::Arc};

use bh_provider::{
    BlockKind, Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream,
};
use bh_types::{
    ContentBlock, JsonText, ProviderKind, ReasoningBlock, StopReason, TextBlock, ToolCallId,
    ToolUseBlock, Usage,
    ipc::{
        CloseReason, CompletedBlock, ContextLimit, LimitSource, RequestUsage, StreamFrame, UiEvent,
    },
};
use futures_util::StreamExt;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::{coalescer::Coalescer, errors};

pub trait FrameSink: Send + Sync {
    fn send(&self, frame: StreamFrame) -> Result<(), String>;
}

impl FrameSink for tauri::ipc::Channel<StreamFrame> {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        tauri::ipc::Channel::send(self, frame).map_err(|error| error.to_string())
    }
}

#[derive(Debug)]
pub struct TurnRun {
    pub blocks: Vec<ContentBlock>,
    pub malformed: Vec<ToolCallId>,
    pub close: CloseReason,
    pub usage: Option<Usage>,
}

#[derive(Debug, Default)]
struct BlockCollector {
    done: BTreeMap<u32, ContentBlock>,
    partial_text: BTreeMap<u32, String>,
    partial_reasoning: BTreeMap<u32, String>,
    started_calls: Vec<(u32, ToolCallId, String)>,
    malformed: Vec<ToolCallId>,
    usage: Option<Usage>,
    raw_stop: Option<String>,
}

const INTERRUPTED_REASONING: &str = "interrupted";

impl BlockCollector {
    fn observe(&mut self, event: &ProviderEvent) {
        match event {
            ProviderEvent::TextDelta { index, text } => {
                self.partial_text.entry(*index).or_default().push_str(text);
            }
            ProviderEvent::ReasoningSummaryDelta { index, text } => {
                self.partial_reasoning
                    .entry(*index)
                    .or_default()
                    .push_str(text);
            }
            ProviderEvent::BlockStart {
                index,
                kind: BlockKind::ToolUse { call_id, name },
            } => self
                .started_calls
                .push((*index, call_id.clone(), name.clone())),
            ProviderEvent::BlockDone { index, block } => {
                self.partial_text.remove(index);
                let mut block = block.clone();
                if let ContentBlock::Reasoning(reasoning) = &mut block {
                    let streamed = self.partial_reasoning.remove(index);
                    if reasoning.summary.as_ref().is_none_or(String::is_empty) {
                        reasoning.summary = streamed;
                    }
                }
                self.done.insert(*index, block);
            }
            ProviderEvent::UsageUpdate { usage } => self.usage = Some(*usage),
            ProviderEvent::MessageStop {
                raw_stop, usage, ..
            } => {
                if usage.total_input().saturating_add(usage.output_tokens) > 0 {
                    self.usage = Some(*usage);
                }
                self.raw_stop.clone_from(raw_stop);
            }
            _ => {}
        }
    }

    fn malformed_call(&mut self, call_id: &ToolCallId) -> bool {
        let Some((index, _, name)) = self
            .started_calls
            .iter()
            .find(|(_, started, _)| started == call_id)
        else {
            return false;
        };
        if self.done.contains_key(index) || self.malformed.contains(call_id) {
            return false;
        }
        let Ok(arguments) = JsonText::new("{}".to_owned()) else {
            return false;
        };
        self.done.insert(
            *index,
            ContentBlock::ToolUse(ToolUseBlock {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments,
                provider_item_id: None,
            }),
        );
        self.malformed.push(call_id.clone());
        true
    }

    fn into_blocks(self, provider: ProviderKind) -> Vec<ContentBlock> {
        let mut blocks = self.done;
        for (index, summary) in self.partial_reasoning {
            if summary.trim().is_empty() || blocks.contains_key(&index) {
                continue;
            }
            let Ok(raw) = serde_json::value::to_raw_value(&serde_json::json!({ "text": summary }))
            else {
                continue;
            };
            blocks.insert(
                index,
                ContentBlock::Reasoning(ReasoningBlock {
                    provider,
                    origin: Some(INTERRUPTED_REASONING.to_owned()),
                    raw,
                    summary: Some(summary),
                }),
            );
        }
        for (index, text) in self.partial_text {
            blocks
                .entry(index)
                .or_insert(ContentBlock::Text(TextBlock { text }));
        }
        blocks.into_values().collect()
    }
}

fn close_stop_reason(close: &CloseReason) -> Option<StopReason> {
    match close {
        CloseReason::Completed { stop_reason } => Some(*stop_reason),
        _ => None,
    }
}

fn credential_rejected(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Http { status: 401, .. })
}

async fn open(
    provider: &dyn Provider,
    request: ProviderRequest,
    cancel: &CancellationToken,
    correlation_id: &str,
    renew: impl AsyncFnOnce() -> Option<Arc<dyn Provider>>,
) -> Result<ProviderStream, ProviderError> {
    match provider.stream(request.clone(), cancel.clone()).await {
        Err(error) if credential_rejected(&error) => {
            tracing::info!(correlation_id, "the sign-in was refused, renewing it once");
            match renew().await {
                Some(renewed) => renewed.stream(request, cancel.clone()).await,
                None => Err(error),
            }
        }
        opened => opened,
    }
}

pub async fn drive(
    provider: &dyn Provider,
    request: ProviderRequest,
    cancel: CancellationToken,
    correlation_id: &str,
    sink: &impl FrameSink,
    renew: impl AsyncFnOnce() -> Option<Arc<dyn Provider>>,
) -> TurnRun {
    let started = std::time::Instant::now();
    let mut collector = BlockCollector::default();
    let model = request.model.clone();
    let outcome = match open(provider, request, &cancel, correlation_id, renew).await {
        Ok(events) => {
            tracing::info!(
                correlation_id,
                elapsed_ms = started.elapsed().as_millis(),
                "provider stream opened"
            );
            pump(
                events,
                &cancel,
                &mut collector,
                sink,
                correlation_id,
                started,
            )
            .await
        }
        Err(error) => Err(error),
    };
    let close = match outcome {
        Ok(stop_reason) => CloseReason::Completed { stop_reason },
        Err(_) if cancel.is_cancelled() => CloseReason::Cancelled,
        Err(ProviderError::Cancelled) => CloseReason::Cancelled,
        Err(error) => {
            crate::logging::failure(
                "the model request failed",
                error.code(),
                &error.to_string(),
                correlation_id,
            );
            CloseReason::Failed {
                error: errors::from_provider(&error, correlation_id),
            }
        }
    };
    let context_window = provider
        .capabilities(&model)
        .context_window
        .and_then(|value| u32::try_from(value).ok());
    let usage = collector.usage;
    let malformed = std::mem::take(&mut collector.malformed);
    let raw_stop = collector.raw_stop.take();
    let blocks = collector.into_blocks(provider.kind());
    tracing::info!(
        correlation_id,
        elapsed_ms = started.elapsed().as_millis(),
        stop_reason = ?close_stop_reason(&close),
        raw_stop = raw_stop.as_deref().unwrap_or(""),
        block_count = blocks.len(),
        usage_received = usage.is_some(),
        "turn stream done"
    );
    if usage.is_some() || context_window.is_some() {
        let frame = StreamFrame::Usage(RequestUsage {
            cache: None,
            usage,
            context: Some(ContextLimit {
                tokens: context_window,
                source: LimitSource::Assumed,
            }),
        });
        if let Err(error) = sink.send(frame) {
            tracing::warn!(correlation_id, %error, "the usage frame could not be delivered");
        }
    }
    TurnRun {
        blocks,
        malformed,
        close,
        usage,
    }
}

async fn pump(
    mut events: ProviderStream,
    cancel: &CancellationToken,
    collector: &mut BlockCollector,
    sink: &impl FrameSink,
    correlation_id: &str,
    started: std::time::Instant,
) -> Result<StopReason, ProviderError> {
    let mut first_chunk = None;
    let mut first_activity = true;
    let mut coalescer = Coalescer::default();
    let mut stop_reason = None;
    let result = loop {
        let deadline = coalescer.deadline();
        let flush_timer = async move {
            match deadline {
                Some(deadline) => sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => break Err(ProviderError::Cancelled),
            item = events.next() => match item {
                None => break stop_reason.ok_or(ProviderError::TruncatedStream),
                Some(Err(ProviderError::MalformedToolArguments { call_id, .. }))
                    if collector.malformed_call(&call_id) => {}
                Some(Err(error)) => break Err(error),
                Some(Ok(event)) => {
                    if first_chunk.is_none() {
                        first_chunk = Some(started.elapsed());
                        tracing::info!(
                            correlation_id,
                            elapsed_ms = started.elapsed().as_millis(),
                            "first chunk"
                        );
                    }
                    if let ProviderEvent::MessageStop { stop_reason: reason, .. } = &event {
                        stop_reason = Some(*reason);
                    }
                    collector.observe(&event);
                    if let Some(ui_event) = to_ui_event(event) {
                        if first_activity {
                            first_activity = false;
                            tracing::info!(correlation_id, elapsed_ms = started.elapsed().as_millis(), "first UI activity");
                        }
                        if let Some(frame) = coalescer.push(ui_event, Instant::now())
                            && let Err(error) = deliver(sink, frame, cancel)
                        {
                            break Err(error);
                        }
                    }
                }
            },
            () = flush_timer => {
                if let Some(frame) = coalescer.flush()
                    && let Err(error) = deliver(sink, frame, cancel)
                {
                    break Err(error);
                }
            }
        }
    };
    if let Some(frame) = coalescer.flush() {
        deliver(sink, frame, cancel)?;
    }
    result
}

fn deliver(
    sink: &impl FrameSink,
    frame: StreamFrame,
    cancel: &CancellationToken,
) -> Result<(), ProviderError> {
    sink.send(frame).map_err(|error| {
        tracing::warn!(%error, "frame delivery failed, cancelling the turn");
        cancel.cancel();
        ProviderError::Cancelled
    })
}

fn to_ui_event(event: ProviderEvent) -> Option<UiEvent> {
    match event {
        ProviderEvent::BlockStart {
            kind: BlockKind::Reasoning,
            ..
        } => Some(UiEvent::Thinking),
        ProviderEvent::BlockStart {
            kind: BlockKind::ToolUse { name, .. },
            ..
        } => Some(UiEvent::PreparingTool { name }),
        ProviderEvent::TextDelta { index, text } => Some(UiEvent::TextDelta { index, text }),
        ProviderEvent::ReasoningSummaryDelta { index, text } => {
            Some(UiEvent::ReasoningDelta { index, text })
        }
        ProviderEvent::BlockDone { index, block } => {
            let block = match block {
                ContentBlock::Text(text) => CompletedBlock::Text { text: text.text },
                ContentBlock::Reasoning(reasoning) => CompletedBlock::Reasoning {
                    summary: reasoning.summary.unwrap_or_default(),
                },
                ContentBlock::ToolUse(_) | ContentBlock::ToolResult(_) | ContentBlock::Image(_) => {
                    return None;
                }
            };
            Some(UiEvent::BlockDone { index, block })
        }
        ProviderEvent::Warning { code, message } => {
            tracing::warn!(code, message, "provider warning");
            None
        }
        ProviderEvent::MessageStart { .. }
        | ProviderEvent::BlockStart { .. }
        | ProviderEvent::ToolArgumentsDelta { .. }
        | ProviderEvent::UsageUpdate { .. }
        | ProviderEvent::MessageStop { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use bh_provider::{
        CacheCapabilities, CacheMode, CachePlan, Provider, ProviderCapabilities, ProviderError,
        ProviderEvent, ProviderRequest, ProviderStream, ReasoningConfig, ReasoningDisplay,
    };
    use bh_types::{
        Effort, ProviderKind, StopReason, SystemPrompt, Usage,
        ipc::{CloseReason, StreamFrame},
    };
    use futures_util::{StreamExt, future::BoxFuture};
    use tokio_util::sync::CancellationToken;

    use super::FrameSink;

    use super::open;

    #[test]
    fn starts_signal_activity_without_claiming_execution() {
        use bh_provider::BlockKind;
        use bh_types::ipc::UiEvent;
        let start = |kind| super::to_ui_event(ProviderEvent::BlockStart { index: 1, kind });
        assert_eq!(start(BlockKind::Text), None);
        assert_eq!(start(BlockKind::Reasoning), Some(UiEvent::Thinking));
        assert_eq!(
            start(BlockKind::ToolUse {
                call_id: bh_types::ToolCallId::new("call"),
                name: "read_file".into(),
            }),
            Some(UiEvent::PreparingTool {
                name: "read_file".into()
            })
        );
    }

    struct Scripted {
        refusal: Option<u16>,
        calls: AtomicUsize,
    }

    impl Scripted {
        fn new(refusal: Option<u16>) -> Arc<Self> {
            Arc::new(Self {
                refusal,
                calls: AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Provider for Scripted {
        fn kind(&self) -> ProviderKind {
            ProviderKind::Anthropic
        }

        fn capabilities(&self, _model: &str) -> ProviderCapabilities {
            ProviderCapabilities {
                context_window: Some(1),
                max_output_tokens: 1,
                efforts: Vec::new(),
                reasoning_display: Vec::new(),
                tools: false,
                parallel_tool_calls: false,
                vision_input: false,
                cache: CacheCapabilities {
                    mode: CacheMode::ExplicitBreakpoints,
                    max_breakpoints: 0,
                    min_prefix_tokens: 0,
                    ttls: Vec::new(),
                    lookback_blocks: 0,
                },
                streaming_tool_args: false,
            }
        }

        fn stream(
            &self,
            _request: ProviderRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let refusal = self.refusal;
            Box::pin(async move {
                match refusal {
                    Some(status) => Err(ProviderError::http(status, b"{}", None, None)),
                    None => Ok(futures_util::stream::empty().boxed()),
                }
            })
        }
    }

    fn request() -> ProviderRequest {
        ProviderRequest {
            model: "model".to_owned(),
            system: SystemPrompt::default(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_output_tokens: 1,
            reasoning: ReasoningConfig {
                effort: Effort::None,
                display: ReasoningDisplay::Summarized,
            },
            cache: CachePlan::default(),
        }
    }

    fn status(outcome: Result<ProviderStream, ProviderError>) -> Option<u16> {
        match outcome {
            Ok(_) => None,
            Err(ProviderError::Http { status, .. }) => Some(status),
            Err(other) => panic!("unexpected error {other}"),
        }
    }

    #[tokio::test]
    async fn a_refused_sign_in_is_renewed_once_and_the_turn_opens() {
        let refused = Scripted::new(Some(401));
        let renewed = Scripted::new(None);
        let renewals = AtomicUsize::new(0);
        let handed = Arc::clone(&renewed);
        let outcome = open(
            refused.as_ref(),
            request(),
            &CancellationToken::new(),
            "test",
            async || {
                renewals.fetch_add(1, Ordering::SeqCst);
                Some(handed as Arc<dyn Provider>)
            },
        )
        .await;
        assert_eq!(status(outcome), None);
        assert_eq!(refused.calls(), 1);
        assert_eq!(renewed.calls(), 1);
        assert_eq!(renewals.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refusal_that_cannot_be_renewed_is_reported() {
        let refused = Scripted::new(Some(401));
        let outcome = open(
            refused.as_ref(),
            request(),
            &CancellationToken::new(),
            "test",
            async || None,
        )
        .await;
        assert_eq!(status(outcome), Some(401));
    }

    #[tokio::test]
    async fn a_renewed_sign_in_that_is_refused_again_is_not_renewed_twice() {
        let refused = Scripted::new(Some(401));
        let still_refused = Scripted::new(Some(401));
        let handed = Arc::clone(&still_refused);
        let outcome = open(
            refused.as_ref(),
            request(),
            &CancellationToken::new(),
            "test",
            async || Some(handed as Arc<dyn Provider>),
        )
        .await;
        assert_eq!(status(outcome), Some(401));
        assert_eq!(still_refused.calls(), 1);
    }

    #[tokio::test]
    async fn other_failures_never_renew_the_sign_in() {
        let failing = Scripted::new(Some(500));
        let outcome = open(
            failing.as_ref(),
            request(),
            &CancellationToken::new(),
            "test",
            async || panic!("a server error does not renew the sign-in"),
        )
        .await;
        assert_eq!(status(outcome), Some(500));
    }

    #[derive(Clone, Default)]
    struct Frames(std::sync::Arc<std::sync::Mutex<Vec<StreamFrame>>>);

    impl FrameSink for Frames {
        fn send(&self, frame: StreamFrame) -> Result<(), String> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(frame);
            Ok(())
        }
    }

    struct Metered;

    impl Provider for Metered {
        fn kind(&self) -> ProviderKind {
            ProviderKind::Anthropic
        }

        fn capabilities(&self, _model: &str) -> ProviderCapabilities {
            ProviderCapabilities {
                context_window: Some(1_000_000),
                max_output_tokens: 1,
                efforts: Vec::new(),
                reasoning_display: Vec::new(),
                tools: false,
                parallel_tool_calls: false,
                vision_input: false,
                cache: CacheCapabilities {
                    mode: CacheMode::ExplicitBreakpoints,
                    max_breakpoints: 0,
                    min_prefix_tokens: 0,
                    ttls: Vec::new(),
                    lookback_blocks: 0,
                },
                streaming_tool_args: false,
            }
        }

        fn stream(
            &self,
            _request: ProviderRequest,
            _cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
            Box::pin(async move {
                Ok(futures_util::stream::iter(vec![
                    Ok(ProviderEvent::MessageStart {
                        id: "msg".to_owned(),
                        model: "model".to_owned(),
                        usage: Usage::default(),
                    }),
                    Ok(ProviderEvent::TextDelta {
                        index: 0,
                        text: "hi".to_owned(),
                    }),
                    Ok(ProviderEvent::UsageUpdate {
                        usage: Usage {
                            input_tokens: 100,
                            cache_read_tokens: 20,
                            ..Usage::default()
                        },
                    }),
                    Ok(ProviderEvent::MessageStop {
                        stop_reason: StopReason::EndTurn,
                        raw_stop: None,
                        usage: Usage::default(),
                    }),
                ])
                .boxed())
            })
        }
    }

    #[test]
    fn a_reasoning_summary_without_a_block_end_is_kept() {
        let mut collector = super::BlockCollector::default();
        collector.observe(&ProviderEvent::ReasoningSummaryDelta {
            index: 0,
            text: "weighing the options".to_owned(),
        });
        collector.observe(&ProviderEvent::ReasoningSummaryDelta {
            index: 2,
            text: "  ".to_owned(),
        });
        let blocks = collector.into_blocks(ProviderKind::Gemini);
        assert_eq!(blocks.len(), 1);
        let bh_types::ContentBlock::Reasoning(reasoning) = &blocks[0] else {
            panic!("expected a reasoning block");
        };
        assert_eq!(reasoning.summary.as_deref(), Some("weighing the options"));
        assert_eq!(reasoning.provider, ProviderKind::Gemini);
    }

    #[test]
    fn a_finished_reasoning_block_is_not_replaced_by_its_stream() {
        let mut collector = super::BlockCollector::default();
        collector.observe(&ProviderEvent::ReasoningSummaryDelta {
            index: 0,
            text: "streamed".to_owned(),
        });
        collector.observe(&ProviderEvent::BlockDone {
            index: 0,
            block: bh_types::ContentBlock::Reasoning(bh_types::ReasoningBlock {
                provider: ProviderKind::Gemini,
                origin: None,
                raw: serde_json::value::to_raw_value(&serde_json::json!({})).unwrap(),
                summary: Some("final".to_owned()),
            }),
        });
        let blocks = collector.into_blocks(ProviderKind::Gemini);
        assert_eq!(blocks.len(), 1);
        let bh_types::ContentBlock::Reasoning(reasoning) = &blocks[0] else {
            panic!("expected a reasoning block");
        };
        assert_eq!(reasoning.summary.as_deref(), Some("final"));
    }

    #[test]
    fn usage_reported_only_when_the_message_stops_is_kept() {
        let mut collector = super::BlockCollector::default();
        collector.observe(&ProviderEvent::MessageStop {
            stop_reason: StopReason::EndTurn,
            raw_stop: None,
            usage: Usage {
                input_tokens: 30,
                output_tokens: 4,
                ..Usage::default()
            },
        });
        let usage = collector.usage.expect("the stop usage is recorded");
        assert_eq!(usage.total_input(), 30);
        assert_eq!(usage.output_tokens, 4);
    }

    #[tokio::test]
    async fn the_turn_reports_the_usage_and_the_window_it_ran_with() {
        let frames = Frames::default();
        let run = super::drive(
            &Metered,
            request(),
            CancellationToken::new(),
            "test",
            &frames,
            async || None,
        )
        .await;
        assert!(matches!(run.close, CloseReason::Completed { .. }));
        let frames = frames
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let reported = frames
            .iter()
            .find_map(|frame| match frame {
                StreamFrame::Usage(usage) => Some(usage.clone()),
                _ => None,
            })
            .expect("the turn reports its usage");
        assert_eq!(reported.usage.map(|usage| usage.total_input()), Some(120));
        assert_eq!(
            reported.context.and_then(|context| context.tokens),
            Some(1_000_000)
        );
    }
}
