use std::time::Duration;

use bh_provider::{ProviderError, ProviderEvent, ProviderStream};
use bh_types::ProviderKind;
use futures_util::{StreamExt, stream};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    chat_stream::ChatDecoder,
    stream::{Deadlines, provider_events},
};

#[test]
fn freebuff_version_rejection_is_not_a_transient_outage() {
    let message = "This version of Freebuff is out of date";
    let wrapped = format!("Chat failed: HTTP 410 {message}");
    for (status, body) in [(410, message), (503, wrapped.as_str())] {
        let error = crate::freebuff_version_error(status, body).unwrap();
        assert!(!error.is_retryable());
        assert!(error.to_string().contains("HTTP 410"));
    }
    assert!(crate::freebuff_version_error(503, "Service unavailable").is_none());
    assert!(crate::freebuff_version_error(503, message).is_none());
}

fn events(
    chunks: Vec<Result<Vec<u8>, ProviderError>>,
    cancel: CancellationToken,
) -> ProviderStream {
    provider_events(
        stream::iter(chunks).chain(stream::pending()),
        ChatDecoder::new(
            "model".to_owned(),
            Vec::new(),
            ProviderKind::Compatible,
            Some("origin".to_owned()),
        ),
        cancel,
        Deadlines {
            first_event: Instant::now() + Duration::from_secs(5),
            idle: Duration::from_secs(5),
        },
    )
}

#[tokio::test]
async fn cancellation_mid_call_ends_the_stream() {
    let cancel = CancellationToken::new();
    let chunk = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\"}}]}}]}\n\n".to_vec();
    let mut events = events(vec![Ok(chunk)], cancel.clone());
    timeout(Duration::from_secs(1), async {
        loop {
            match events.next().await {
                Some(Ok(ProviderEvent::ToolArgumentsDelta { .. })) => break,
                Some(Ok(_)) => {}
                other => panic!("the tool call did not start: {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    assert!(matches!(
        events.next().await,
        Some(Err(ProviderError::Cancelled))
    ));
    assert!(events.next().await.is_none());
}

#[tokio::test]
async fn a_provider_error_ends_the_stream_once() {
    let chunk =
        b"data: {\"error\":{\"type\":\"provider_error\",\"message\":\"failed\"}}\n\n".to_vec();
    let mut events = events(vec![Ok(chunk)], CancellationToken::new());
    assert!(matches!(
        events.next().await,
        Some(Err(ProviderError::Stream { .. }))
    ));
    assert!(
        timeout(Duration::from_millis(200), events.next())
            .await
            .expect("an error must terminate the stream")
            .is_none()
    );
}

#[tokio::test]
async fn a_transport_error_ends_the_stream_once() {
    let mut events = events(
        vec![Err(ProviderError::Protocol {
            message: "transport failed".to_owned(),
        })],
        CancellationToken::new(),
    );
    assert!(matches!(
        events.next().await,
        Some(Err(ProviderError::Protocol { .. }))
    ));
    assert!(
        timeout(Duration::from_millis(200), events.next())
            .await
            .expect("a transport error must terminate the stream")
            .is_none()
    );
}

#[tokio::test]
async fn malformed_arguments_do_not_end_the_stream() {
    let chunk = b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{bad\"}},{\"index\":1,\"id\":\"b\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n".to_vec();
    let events: Vec<_> = timeout(
        Duration::from_secs(1),
        events(vec![Ok(chunk)], CancellationToken::new()).collect(),
    )
    .await
    .unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Err(ProviderError::MalformedToolArguments { .. })))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Ok(ProviderEvent::BlockDone {
            block: bh_types::ContentBlock::ToolUse(_),
            ..
        })
    )));
    assert!(matches!(
        events.last(),
        Some(Ok(ProviderEvent::MessageStop { .. }))
    ));
}
