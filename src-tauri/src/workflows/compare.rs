use std::sync::{Mutex, PoisonError};

use bh_types::{
    Usage,
    ipc::{ErrorEnvelope, StreamFrame},
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{Charged, answer_into, ledger, question, reference};
use crate::{
    commands::{self, AppState},
    errors, providers,
    turn::FrameSink,
};

const MAX_ANSWER_TOKENS: u32 = 16_000;

const SYSTEM: &str = "Answer the user's request. Another model is answering the same request so that the user can compare the two. You have no tools here: do not claim to have read files, run commands or changed anything.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    model: String,
    text: Option<String>,
    error: Option<String>,
    elapsed_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    cost_micros: Option<u64>,
}

struct Measured<'a> {
    charged: Charged<'a>,
    usage: Mutex<Usage>,
}

impl FrameSink for Measured<'_> {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        if let StreamFrame::Usage(request) = &frame
            && let Some(usage) = request.usage
        {
            *self.usage.lock().unwrap_or_else(PoisonError::into_inner) = usage;
        }
        self.charged.send(frame)
    }
}

async fn one(
    state: &AppState,
    session: &str,
    prompt: &str,
    context: &str,
    entry: &str,
) -> Comparison {
    let mut result = Comparison {
        model: entry.to_owned(),
        ..Comparison::default()
    };
    let started = std::time::Instant::now();
    let outcome = async {
        let (provider, model) =
            bh_config::fallback_target(entry).ok_or("Choose a model for both sides.")?;
        let mut settings = state.settings_for(session);
        provider.clone_into(&mut settings.provider);
        model.clone_into(&mut settings.model);
        let resolved = providers::resolve(
            state,
            &settings,
            &format!("compare-{:032x}", rand::random::<u128>()),
        )
        .await
        .map_err(|error| error.message)?;
        let price = resolved.price(state.catalog(), &settings);
        let ledger = ledger(state, session, &settings, price)?;
        let sink = Measured {
            charged: Charged(Some(&ledger)),
            usage: Mutex::default(),
        };
        let provider = resolved.provider.as_ref();
        let effort = commands::parse_effort(&settings.effort);
        let capabilities = provider.capabilities(&settings.model);
        let mut request = question(
            SYSTEM,
            format!("Conversation so far, for reference:\n{context}\n\nRequest:\n{prompt}"),
            settings.model,
            provider,
        );
        request.max_output_tokens = MAX_ANSWER_TOKENS.min(capabilities.max_output_tokens);
        request.reasoning.effort = effort.clamp_to(&capabilities.efforts);
        let answered = answer_into(provider, request, &sink, CancellationToken::new()).await;
        ledger.save();
        let usage = *sink.usage.lock().unwrap_or_else(PoisonError::into_inner);
        result.input_tokens = usage.total_input();
        result.output_tokens = usage.output_tokens;
        result.cost_micros = bh_types::request_cost(price, usage, crate::automations::now_secs());
        answered
    }
    .await;
    result.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match outcome {
        Ok(text) => result.text = Some(text),
        Err(error) => result.error = Some(error),
    }
    result
}

#[tauri::command]
pub async fn compare_models(
    state: tauri::State<'_, AppState>,
    session: String,
    prompt: String,
    models: Vec<String>,
) -> Result<Vec<Comparison>, ErrorEnvelope> {
    let invalid = |message: &str| errors::invalid_request(message, "compare");
    if prompt.trim().is_empty() || prompt.len() > 32_000 {
        return Err(invalid("Write a request of up to 32,000 bytes."));
    }
    let [left, right] = models.as_slice() else {
        return Err(invalid("Choose two models."));
    };
    if left == right {
        return Err(invalid("Choose two different models."));
    }
    let context = reference(&state, &session).map_err(|error| invalid(&error))?;
    let (left, right) = tokio::join!(
        one(&state, &session, &prompt, &context, left),
        one(&state, &session, &prompt, &context, right),
    );
    Ok(vec![left, right])
}
