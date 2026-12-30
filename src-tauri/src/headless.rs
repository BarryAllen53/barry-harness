use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use bh_types::ipc::{CloseReason, StreamFrame, ToolDecision};
use tokio_util::sync::CancellationToken;

use crate::{
    agent::{self, Agent},
    approvals::Approvals,
    commands::AppState,
    providers,
    turn::FrameSink,
};

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(60);
const RUN_TIMEOUT: Duration = Duration::from_mins(15);

pub struct Options {
    pub prompt: String,
    pub project: Option<PathBuf>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub allowed_tools: Vec<String>,
}

pub struct Outcome {
    pub text: String,
    pub close: CloseReason,
    pub price: Option<bh_types::Price>,
}

struct Forward<'a> {
    inner: Arc<dyn FrameSink>,
    approvals: &'a Approvals,
    session: &'a str,
    text: Arc<Mutex<String>>,
}

impl FrameSink for Forward<'_> {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        match &frame {
            StreamFrame::Approval { call_id, .. } => {
                let _ = self
                    .approvals
                    .decide(self.session, call_id, ToolDecision::Deny);
            }
            StreamFrame::Batch { events } => {
                let mut text = self
                    .text
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for event in events {
                    if let bh_types::ipc::UiEvent::TextDelta { text: delta, .. } = event {
                        text.push_str(delta);
                    }
                }
            }
            _ => {}
        }
        self.inner.send(frame)
    }
}

fn new_session_id() -> String {
    format!("exec-{:032x}", rand::random::<u128>())
}

#[allow(clippy::too_many_lines)]
pub async fn run_once(
    state: &AppState,
    options: Options,
    sink: Arc<dyn FrameSink>,
) -> Result<Outcome, String> {
    if options.prompt.trim().is_empty() {
        return Err("Provide a prompt.".to_owned());
    }
    let mut settings = state.readable_settings().map_err(|error| error.message)?;
    if let Some(path) = &options.project {
        settings = crate::sessions::settings_in_folder(settings, path);
    }
    if let Some(provider) = &options.provider {
        settings.provider = provider.clone();
    }
    if let Some(model) = &options.model {
        settings.model = model.clone();
    }
    if settings.model.trim().is_empty() {
        return Err("Select a model in Settings first.".to_owned());
    }
    let root = match &options.project {
        Some(path) => {
            let root = path
                .canonicalize()
                .map_err(|error| format!("The project folder cannot be read: {error}"))?;
            if !root.is_dir() {
                return Err("The project path is not a folder.".to_owned());
            }
            root
        }
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    crate::apply_tool_settings(&settings);
    let session = new_session_id();
    for tool in &options.allowed_tools {
        state.approvals().allow(&session, tool);
    }
    crate::catalog::learn_price(state, &settings).await;
    let resolved = tokio::time::timeout(
        RESOLVE_TIMEOUT,
        providers::resolve(state, &settings, &session),
    )
    .await
    .map_err(|_| "The provider took too long to prepare.".to_owned())?
    .map_err(|error| error.message)?;
    let price = resolved.price(state.catalog(), &settings);
    let mut run = crate::run_context::RunContext::root(session.clone());
    run.set_model(&settings.provider, &settings.model);
    run.ledger = state.history().map(|store| {
        crate::run_context::Ledger::new(
            Arc::clone(store),
            session.clone(),
            false,
            settings.budget,
            price,
        )
    });
    let provider = resolved.provider;
    let (mut request, _user, permission) = crate::local_api::prepare_request(
        provider.as_ref(),
        &settings,
        Vec::new(),
        options.prompt.clone(),
    );
    let builtins = bh_tools::builtins();
    for name in &options.allowed_tools {
        if request.tools.iter().any(|tool| tool.name == *name) {
            continue;
        }
        if let Some(spec) = builtins.iter().find(|tool| tool.name == *name) {
            request.tools.push(spec.clone());
        } else {
            return Err(format!("Unknown tool: {name}"));
        }
    }
    let text = Arc::new(Mutex::new(String::new()));
    let forward = Forward {
        inner: sink,
        approvals: state.approvals(),
        session: &session,
        text: Arc::clone(&text),
    };
    let cancel = CancellationToken::new();
    let agent = Agent {
        session: &session,
        project: Some(&root),
        permission,
        shell: bh_tools::Shell::parse(&settings.shell),
        review: None,
        approvals: state.approvals(),
        cancel: cancel.clone(),
        correlation: &session,
        store: None,
        tasks: None,
        todos: None,
        extensions: None,
        text_tools: false,
        run: Some(&run),
    };
    let renew: agent::Renew = Box::new(|| Box::pin(async { None }));
    let result = tokio::time::timeout(
        RUN_TIMEOUT,
        agent::run(provider.as_ref(), request, &agent, &forward, &renew),
    )
    .await;
    state.approvals().forget(&session);
    bh_tools::reset_session(&session);
    let close = if let Ok(run) = result {
        run.close
    } else {
        cancel.cancel();
        CloseReason::Cancelled
    };
    let text = text
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Ok(Outcome { text, close, price })
}
