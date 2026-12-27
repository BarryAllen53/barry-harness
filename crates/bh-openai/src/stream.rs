use std::{collections::VecDeque, pin::Pin, time::Duration};

use bh_provider::{
    ProviderError, ProviderEvent, ProviderStream, SseDecoder, SseEvent, TimeoutPhase,
};
use futures_util::{Stream, StreamExt, stream};
use serde_json::Value;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const FAR_FUTURE: Duration = Duration::from_hours(24 * 365 * 30);

pub(crate) fn deadline_after(budget: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(budget).unwrap_or(now + FAR_FUTURE)
}

#[derive(Clone, Copy)]
pub(crate) struct Deadlines {
    pub(crate) first_event: Instant,
    pub(crate) idle: Duration,
}

pub(crate) type Item = Result<ProviderEvent, ProviderError>;

pub(crate) trait Decode {
    fn decode(&mut self, event: &SseEvent) -> Vec<Item>;

    fn end_of_stream(&mut self) -> Vec<Item>;
}

struct Pump<S, D> {
    chunks: Pin<Box<S>>,
    events: D,
    decoder: SseDecoder,
    pending: VecDeque<Item>,
    cancel: CancellationToken,
    idle: Duration,
    deadline: Instant,
    received_event: bool,
    finished: bool,
}

pub(crate) fn provider_events<S, B, D>(
    chunks: S,
    events: D,
    cancel: CancellationToken,
    deadlines: Deadlines,
) -> ProviderStream
where
    S: Stream<Item = Result<B, ProviderError>> + Send + 'static,
    B: AsRef<[u8]>,
    D: Decode + Send + 'static,
{
    let pump = Pump {
        chunks: Box::pin(chunks),
        events,
        decoder: SseDecoder::new(),
        pending: VecDeque::new(),
        cancel,
        idle: deadlines.idle,
        deadline: deadlines.first_event,
        received_event: false,
        finished: false,
    };
    stream::unfold(pump, |mut pump| async move {
        let item = pump.next_item().await?;
        Some((item, pump))
    })
    .boxed()
}

impl<S, B, D> Pump<S, D>
where
    S: Stream<Item = Result<B, ProviderError>>,
    B: AsRef<[u8]>,
    D: Decode,
{
    async fn next_item(&mut self) -> Option<Item> {
        loop {
            if self.finished && self.pending.is_empty() {
                return None;
            }
            if self.cancel.is_cancelled() {
                return Some(self.fail(ProviderError::Cancelled));
            }
            if let Some(item) = self.pending.pop_front() {
                if matches!(item, Err(ref error) if !matches!(error, ProviderError::MalformedToolArguments { .. }))
                {
                    self.finished = true;
                    self.pending.clear();
                }
                return Some(item);
            }
            let phase = if self.received_event {
                TimeoutPhase::Idle
            } else {
                TimeoutPhase::FirstEvent
            };
            let next = tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Some(self.fail(ProviderError::Cancelled)),
                next = tokio::time::timeout_at(self.deadline, self.chunks.next()) => next,
            };
            match next {
                Err(_) => return Some(self.fail(ProviderError::Timeout { phase })),
                Ok(None) => {
                    self.finished = true;
                    match self.decoder.finish() {
                        Ok(events) => self.absorb(events),
                        Err(error) => {
                            self.pending.push_back(Err(ProviderError::Protocol {
                                message: error.to_string(),
                            }));
                        }
                    }
                    self.pending.extend(self.events.end_of_stream());
                    if !self.pending.is_empty() {
                        continue;
                    }
                    return Some(self.fail(ProviderError::TruncatedStream));
                }
                Ok(Some(Err(error))) => return Some(self.fail(error)),
                Ok(Some(Ok(chunk))) => self.consume(chunk.as_ref()),
            }
        }
    }

    fn fail(&mut self, error: ProviderError) -> Item {
        self.finished = true;
        self.pending.clear();
        Err(error)
    }

    fn consume(&mut self, chunk: &[u8]) {
        let events = match self.decoder.feed(chunk) {
            Ok(events) => events,
            Err(error) => {
                self.finished = true;
                self.pending.push_back(Err(ProviderError::Protocol {
                    message: error.to_string(),
                }));
                return;
            }
        };
        self.absorb(events);
    }

    fn absorb(&mut self, events: Vec<SseEvent>) {
        if events.is_empty() {
            return;
        }
        self.received_event = true;
        self.deadline = deadline_after(self.idle);
        for event in events {
            for item in self.events.decode(&event) {
                if matches!(item, Ok(ProviderEvent::MessageStop { .. })) {
                    self.finished = true;
                }
                self.pending.push_back(item);
            }
        }
    }
}

pub(crate) fn input_usage(
    usage: &Value,
    total_key: &str,
    details_key: &str,
    previous: bh_types::Usage,
) -> bh_types::Usage {
    let details = usage.get(details_key);
    let read = [
        details.and_then(|value| value.get("cached_tokens")),
        usage.get("prompt_cache_hit_tokens"),
        usage.get("cached_tokens"),
        usage.get("cache_read_input_tokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_u64)
    .unwrap_or(previous.cache_read_tokens);
    let (written, short, long) = cache_writes(details, usage, previous);
    let total = usage
        .get(total_key)
        .and_then(Value::as_u64)
        .or_else(|| {
            usage
                .get("prompt_cache_miss_tokens")
                .and_then(Value::as_u64)
                .map(|miss| read.saturating_add(miss))
        })
        .unwrap_or_else(|| previous.total_input().max(read.saturating_add(written)));
    let cached = read.min(total);
    let remaining = total - cached;
    let long = long.min(remaining);
    let short = short.min(remaining - long);
    bh_types::Usage {
        input_tokens: remaining - long - short,
        cache_read_tokens: cached,
        cache_write_5m_tokens: short,
        cache_write_1h_tokens: long,
        ..previous
    }
}

fn cache_writes(
    details: Option<&Value>,
    usage: &Value,
    previous: bh_types::Usage,
) -> (u64, u64, u64) {
    let total = [
        details.and_then(|value| value.get("cache_write_tokens")),
        usage.get("cache_write_tokens"),
        usage.get("cache_created_input_tokens"),
        usage.get("cache_creation_input_tokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_u64);
    let split = details.and_then(|details| details.get("cache_write_tokens_details"));
    if total.is_none() && split.is_none() {
        let short = previous.cache_write_5m_tokens;
        let long = previous.cache_write_1h_tokens;
        return (short.saturating_add(long), short, long);
    }
    let short = split
        .and_then(|split| split.get("ttl_30m_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let long = split
        .and_then(|split| split.get("ttl_12h_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = total.unwrap_or(0).max(short.saturating_add(long));
    (total, total - long, long)
}

#[cfg(test)]
mod tests {
    use super::cache_writes;
    use serde_json::json;

    #[test]
    fn compatible_usage_preserves_partial_counts_and_prefers_valid_details() {
        let parse = |value, previous| {
            super::input_usage(&value, "prompt_tokens", "prompt_tokens_details", previous)
        };
        let first = parse(
            json!({"prompt_cache_hit_tokens":60,"prompt_cache_miss_tokens":40,"cached_tokens":0}),
            bh_types::Usage::default(),
        );
        assert_eq!(first.total_input(), 100);
        assert_eq!(first.cache_read_tokens, 60);
        let next = parse(json!({"cache_created_input_tokens":15}), first);
        assert_eq!(next.input_tokens, 25);
        assert_eq!(next.cache_write_5m_tokens, 15);
        assert_eq!(parse(json!({"completion_tokens":8}), next), next);
        let reset = parse(
            json!({"prompt_tokens_details":{"cached_tokens":0},"cached_tokens":60}),
            next,
        );
        assert_eq!(reset.cache_read_tokens, 0);
        let response = super::input_usage(
            &json!({"input_tokens":80,"input_tokens_details":{"cached_tokens":null},"cached_tokens":40,"cache_write_tokens":90}),
            "input_tokens",
            "input_tokens_details",
            bh_types::Usage::default(),
        );
        assert_eq!(response.total_input(), 80);
        assert_eq!(response.cache_read_tokens, 40);
        assert_eq!(response.cache_write_5m_tokens, 40);
        assert!((response.cache_hit_ratio() - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn partial_write_buckets_preserve_the_reported_total() {
        let details =
            json!({"cache_write_tokens":200, "cache_write_tokens_details":{"ttl_30m_tokens":50}});
        assert_eq!(
            cache_writes(Some(&details), &json!({}), bh_types::Usage::default()),
            (200, 200, 0)
        );
        let details = json!({"cache_write_tokens_details":{"ttl_12h_tokens":75}});
        assert_eq!(
            cache_writes(
                Some(&details),
                &json!({"cache_creation_input_tokens":200}),
                bh_types::Usage::default()
            ),
            (200, 125, 75)
        );
    }
}
