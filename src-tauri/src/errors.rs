use bh_provider::ProviderError;
use bh_types::{ErrorCode, ipc::ErrorEnvelope};

pub fn from_provider(error: &ProviderError, correlation_id: &str) -> ErrorEnvelope {
    if let ProviderError::UsageLimit { reset_at, .. } = error {
        return ErrorEnvelope {
            code: ErrorCode::QuotaExceeded,
            message: usage_limit_message(*reset_at),
            retryable: false,
            user_action: None,
            request_id: None,
            correlation_id: correlation_id.to_owned(),
        };
    }
    let code = error.code();
    if let ProviderError::Reported { message, .. } = error {
        return ErrorEnvelope {
            code,
            message: message.clone(),
            retryable: false,
            user_action: code.user_action(),
            request_id: None,
            correlation_id: correlation_id.to_owned(),
        };
    }
    let (message, request_id) = match error {
        ProviderError::Http {
            status,
            body_excerpt,
            request_id: id,
            ..
        } => {
            let summary = if *status == 413 {
                "The request is too large. Reduce attachments or start a new conversation."
            } else {
                presentable_message(code)
            };
            let mut message = format!("HTTP {status}. {summary}");
            if let Some(detail) = provider_detail(body_excerpt) {
                message.push(' ');
                message.push_str(&detail);
            }
            (message, id.clone())
        }
        ProviderError::InvalidRequest { reason } => {
            (format!("Invalid request. {}", safe_detail(reason)), None)
        }
        _ => (presentable_message(code).to_owned(), None),
    };
    ErrorEnvelope {
        code,
        message,
        retryable: error.is_retryable()
            && !matches!(
                code,
                ErrorCode::InvalidRequest | ErrorCode::ModelUnavailable
            ),
        user_action: code.user_action(),
        request_id,
        correlation_id: correlation_id.to_owned(),
    }
}

pub fn invalid_request(message: &str, correlation_id: &str) -> ErrorEnvelope {
    fixed(ErrorCode::InvalidRequest, message, correlation_id)
}

pub fn internal(correlation_id: &str) -> ErrorEnvelope {
    fixed(
        ErrorCode::Internal,
        "Something went wrong inside Barry while generating the response. Send again.",
        correlation_id,
    )
}

fn usage_limit_message(reset_at: Option<u64>) -> String {
    match reset_at {
        Some(seconds) => format!(
            "Your Claude usage limit is reached. It resets at {:02}:{:02} UTC. Send again after that.",
            seconds / 3600 % 24,
            seconds / 60 % 60
        ),
        None => {
            "Your Claude usage limit is reached. Wait for the window to reset, then send again."
                .to_owned()
        }
    }
}
fn fixed(code: ErrorCode, message: &str, correlation_id: &str) -> ErrorEnvelope {
    ErrorEnvelope {
        code,
        message: message.to_owned(),
        retryable: false,
        user_action: code.user_action(),
        request_id: None,
        correlation_id: correlation_id.to_owned(),
    }
}

fn presentable_message(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::AuthMissing => "Add an API key or sign in through Settings.",
        ErrorCode::AuthInvalid => {
            "The service didn't accept your credentials. Check them in Settings."
        }
        ErrorCode::PermissionDenied => "This API key is not allowed to use the selected model.",
        ErrorCode::RateLimited => "Too many requests right now. Wait a moment, then send again.",
        ErrorCode::QuotaExceeded => {
            "The account has no remaining credit or quota for this provider. Check billing, then send again."
        }
        ErrorCode::Overloaded => "The provider is overloaded. Wait a moment, then send again.",
        ErrorCode::ContextExceeded => {
            "This conversation is too long for the selected model. Start a new conversation or send a shorter message."
        }
        ErrorCode::ModelUnavailable => "The selected model is not available.",
        ErrorCode::NetworkUnreachable => {
            "Barry could not reach the provider. Check the network connection, then send again."
        }
        ErrorCode::Timeout => "The provider took too long to respond. Send again.",
        ErrorCode::TruncatedStream => "The response ended unexpectedly. Send again.",
        ErrorCode::InvalidRequest => "The provider rejected the request.",
        ErrorCode::Cancelled => "The response was stopped.",
        _ => "Something went wrong while generating the response.",
    }
}

fn safe_detail(text: &str) -> String {
    let redacted = crate::logging::redact(&bh_provider::redact_secrets(text));
    let line = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = line.char_indices().nth(500) {
        format!("{}…", &line[..end])
    } else {
        line
    }
}

fn provider_detail(body: &str) -> Option<String> {
    let body = body.trim();
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let text = match &parsed {
        Some(value) => [
            "/error/message",
            "/message",
            "/detail",
            "/error",
            "/error/code",
        ]
        .iter()
        .find_map(|path| value.pointer(path)?.as_str())?,
        None if !body.starts_with(['<', '{', '[']) => body,
        None => return None,
    };
    if text.trim().is_empty() || text.contains(";base64,") {
        return None;
    }
    Some(safe_detail(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_errors_keep_status_and_reason_without_echoing_request_fields() {
        let error = ProviderError::http(
            422,
            br#"{"error":{"message":"Invalid image sk-testsecret"},"input":"private"}"#,
            Some("req-1".into()),
            None,
        );
        let envelope = from_provider(&error, "turn");
        assert_eq!(envelope.request_id.as_deref(), Some("req-1"));
        assert!(envelope.message.contains("HTTP 422"));
        assert!(envelope.message.contains("Invalid image"));
        assert!(!envelope.message.contains("testsecret"));
        assert!(!envelope.message.contains("private"));
        assert!(!envelope.retryable);
    }

    #[test]
    fn oversized_requests_have_actionable_errors_even_with_html_responses() {
        let error = ProviderError::http(413, b"<html>proxy failure</html>", None, None);
        let message = from_provider(&error, "turn").message;
        assert!(message.contains("HTTP 413"));
        assert!(message.contains("too large"));
        assert!(!message.contains("html"));
    }
}
