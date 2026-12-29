use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use bh_tools::{OutputSink, Stream, ToolContext, ToolOutcome};
use bh_types::{JsonText, ToolSpec, ToolUseBlock};

use super::{Agent, RuleVerdict, effective_rule, started_background};
use crate::tasks::Registry;

pub(super) fn suite(
    agent: &Agent<'_>,
    call: &ToolUseBlock,
    root: &Path,
    catalog: &[ToolSpec],
) -> Option<(Arc<Registry>, String)> {
    if !matches!(call.name.as_str(), "test_run" | "project_check")
        || !catalog.iter().any(|tool| tool.name == "task_background")
    {
        return None;
    }
    let tasks = agent.tasks.clone()?;
    let args: serde_json::Value = serde_json::from_str(call.arguments.as_str()).ok()?;
    if args.get("background").is_some_and(|v| v != true)
        || (call.name == "test_run" && !args["filter"].is_null())
        || (call.name == "project_check" && args["kind"] != "test")
    {
        return None;
    }
    let command = bh_tools::preview(
        "project_check",
        &serde_json::json!({"kind":"test","folder":args["folder"]}).to_string(),
        root,
    )
    .command?;
    let mut background = call.clone();
    background.name = "task_background".into();
    background.arguments =
        JsonText::new(serde_json::json!({"command":command}).to_string()).ok()?;
    if matches!(
        effective_rule(agent, &background),
        Some(RuleVerdict::Ask | RuleVerdict::Deny)
    ) {
        return None;
    }
    Some((tasks, command))
}

struct SuiteOutput {
    registry: Arc<Registry>,
    id: String,
    exit: Mutex<Option<(Option<i32>, bool)>>,
}

impl OutputSink for SuiteOutput {
    fn powershell_started(&self, _: &str) {}

    fn output(&self, stream: Stream, text: &str) {
        self.registry.stream(&self.id, stream, text);
    }

    fn exit(&self, code: Option<i32>, _: Duration, truncated: bool) {
        *self
            .exit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((code, truncated));
    }
}

pub(super) async fn run_suite(
    agent: &Agent<'_>,
    call: &ToolUseBlock,
    root: &Path,
    tasks: Arc<Registry>,
    command: String,
    grace: Duration,
) -> ToolOutcome {
    let (id, cancel) = tasks.begin_transient(agent.session, &call.name);
    let output = SuiteOutput {
        registry: tasks.clone(),
        id: id.clone(),
        exit: Mutex::default(),
    };
    let root = root.to_owned();
    let scope = agent.conversation_scope().to_owned();
    let call = call.clone();
    let shell = agent.shell;
    let token = cancel.clone();
    let mut work = Box::pin(async move {
        let context = ToolContext {
            session: &scope,
            scope: &scope,
            root: &root,
            shell,
            cancel: token,
            output: Some(&output),
        };
        let outcome = bh_tools::execute(&call.name, call.arguments.as_str(), &context).await;
        let status = output
            .exit
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if status.is_some_and(|(_, truncated)| truncated) {
            output
                .registry
                .output(&output.id, "\n[command output truncated]\n");
        }
        if status.is_none() || outcome.content.starts_with("tool_timeout:") {
            output.registry.output(&output.id, &outcome.content);
        }
        let code = status.map_or(Some(i32::from(outcome.is_error)), |(code, _)| code);
        output.registry.exit(&output.id, code);
        outcome
    });
    tokio::select! {
        biased;
        () = agent.cancel.cancelled() => cancel.cancel(),
        outcome = &mut work => return outcome,
        () = tokio::time::sleep(grace) => {
            if !cancel.is_cancelled() && tasks.promote_suite(&id, command) {
                tasks.spawn(async move {
                    work.await;
                });
                return started_background(&id);
            }
        }
    }
    work.await
}
