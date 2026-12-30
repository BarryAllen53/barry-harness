use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use bh_config::Settings;
use bh_provider::ProviderRequest;
use bh_types::{ContentBlock, ToolResultPart, ipc::ToolDecision};
use futures_util::FutureExt;
use tokio_util::sync::CancellationToken;

use super::{
    ResolvedChild, RoleResolver, Runtime,
    runtime_tests::{Answering, Mode},
};
use crate::{
    agent::{Agent, CallOutcome, PermissionMode},
    approvals::Approvals,
    learning::Recorder,
    run_context::RunContext,
    tasks::{Registry, TaskState},
};

struct Fixture {
    root: PathBuf,
    context: RunContext,
    approvals: Approvals,
    tasks: Arc<Registry>,
    cancel: CancellationToken,
}

impl Fixture {
    fn new(name: &str, mode: Mode) -> Self {
        Self::recording(name, mode).0
    }

    fn recording(name: &str, mode: Mode) -> (Self, Arc<Mutex<Vec<ProviderRequest>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(Answering {
            seen: Arc::clone(&seen),
            mode,
        });
        let fixture = Self::with(
            name,
            Arc::new(move |_, _| {
                let provider = Arc::clone(&provider);
                Box::pin(async move {
                    Ok(ResolvedChild {
                        price: None,
                        provider,
                        output_limit: 16_000,
                        context_limit: Some(200_000),
                        efforts: Vec::new(),
                        renew: Box::new(|| Box::pin(async { None })),
                    })
                })
            }),
        );
        (fixture, seen)
    }

    fn refusing(name: &str) -> Self {
        Self::with(
            name,
            Arc::new(|_, conversation| {
                Box::pin(async move {
                    Err(crate::errors::invalid_request(
                        "The selected role provider is disabled.",
                        &conversation,
                    ))
                })
            }),
        )
    }

    fn with(name: &str, resolve: RoleResolver) -> Self {
        let root = std::env::temp_dir().join(format!("bh-child-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut context = RunContext::root("lifecycle-root".to_owned());
        context.delegates = Some(Arc::new(Runtime {
            settings: Settings::default(),
            resolve,
            learning: None,
            children: std::sync::Mutex::new(std::collections::HashMap::new()),
        }));
        Self {
            root,
            context,
            approvals: Approvals::default(),
            tasks: Arc::new(Registry::default()),
            cancel: CancellationToken::new(),
        }
    }

    fn learn_into(&mut self, learning: Arc<Recorder>) {
        Arc::get_mut(self.context.delegates.as_mut().unwrap())
            .unwrap()
            .learning = Some(learning);
    }

    fn agent(&self) -> Agent<'_> {
        self.agent_with(PermissionMode::Allow)
    }

    fn agent_with(&self, permission: PermissionMode) -> Agent<'_> {
        Agent {
            session: "lifecycle",
            project: Some(&self.root),
            permission,
            shell: bh_tools::Shell::Auto,
            review: None,
            approvals: &self.approvals,
            cancel: self.cancel.clone(),
            correlation: "test",
            store: None,
            tasks: Some(Arc::clone(&self.tasks)),
            todos: None,
            extensions: None,
            text_tools: false,
            run: Some(&self.context),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

fn split(outcome: CallOutcome) -> (serde_json::Value, bool) {
    let CallOutcome::Result(ContentBlock::ToolResult(result)) = outcome else {
        panic!("tool result expected")
    };
    let ToolResultPart::Text { text } = &result.content[0] else {
        panic!("report expected")
    };
    (serde_json::from_str(text).unwrap(), result.is_error)
}

fn report(outcome: CallOutcome) -> serde_json::Value {
    let (report, failed) = split(outcome);
    assert!(
        failed,
        "the parent received a successful child result: {report}"
    );
    report
}

#[tokio::test]
async fn the_tool_access_setting_changes_the_child_tool_list() {
    for (access, writes) in [
        (bh_router::ToolAccess::ReadOnly, false),
        (bh_router::ToolAccess::Write, true),
    ] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let provider = Arc::new(Answering {
            seen: Arc::clone(&seen),
            mode: Mode::Answer,
        });
        let mut fixture = Fixture::with(
            "tool-access",
            Arc::new(move |_, _| {
                let provider = Arc::clone(&provider);
                Box::pin(async move {
                    Ok(ResolvedChild {
                        price: None,
                        provider,
                        output_limit: 16_000,
                        context_limit: Some(200_000),
                        efforts: Vec::new(),
                        renew: Box::new(|| Box::pin(async { None })),
                    })
                })
            }),
        );
        fixture.context.tool_access = access;
        let sink = super::tests::Recording::default();
        let outcome = super::execute(
            &fixture.agent(),
            0,
            &super::runtime_tests::call("researcher"),
            &sink,
        )
        .await;
        completed_report(outcome);
        let request = seen
            .lock()
            .unwrap()
            .first()
            .cloned()
            .expect("a child request");
        let has_writes = request.tools.iter().any(|tool| {
            matches!(
                tool.name.as_str(),
                "write_file" | "edit_file" | "multi_edit" | "run_shell"
            )
        });
        assert_eq!(has_writes, writes, "{access:?}");
    }
}

#[tokio::test]
async fn a_child_at_the_output_limit_continues_to_a_report() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(Answering {
        seen: Arc::clone(&seen),
        mode: Mode::MaxTokens {
            text: "",
            always: false,
        },
    });
    let fixture = Fixture::with(
        "max-tokens-once",
        Arc::new(move |_, _| {
            let provider = Arc::clone(&provider);
            Box::pin(async move {
                Ok(ResolvedChild {
                    price: None,
                    provider,
                    output_limit: 16_000,
                    context_limit: Some(200_000),
                    efforts: Vec::new(),
                    renew: Box::new(|| Box::pin(async { None })),
                })
            })
        }),
    );
    let sink = super::tests::Recording::default();
    let outcome = super::execute(
        &fixture.agent(),
        0,
        &super::runtime_tests::call("researcher"),
        &sink,
    )
    .await;
    let report = completed_report(outcome);
    assert_eq!(report["report"], "child report");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_child_that_never_writes_a_report_returns_a_diagnostic() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = Arc::new(Answering {
        seen: Arc::clone(&seen),
        mode: Mode::MaxTokens {
            text: "",
            always: true,
        },
    });
    let fixture = Fixture::with(
        "max-tokens-always",
        Arc::new(move |_, _| {
            let provider = Arc::clone(&provider);
            Box::pin(async move {
                Ok(ResolvedChild {
                    price: None,
                    provider,
                    output_limit: 16_000,
                    context_limit: Some(200_000),
                    efforts: Vec::new(),
                    renew: Box::new(|| Box::pin(async { None })),
                })
            })
        }),
    );
    let sink = super::tests::Recording::default();
    let outcome = super::execute(
        &fixture.agent(),
        0,
        &super::runtime_tests::call("researcher"),
        &sink,
    )
    .await;
    let report = report(outcome);
    assert!(
        report["report"]
            .as_str()
            .is_some_and(|text| text.contains("stopped before writing a report")),
        "{report}"
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
}

fn completed_report(outcome: CallOutcome) -> serde_json::Value {
    let (report, failed) = split(outcome);
    assert!(
        !failed,
        "the parent received a failed child result: {report}"
    );
    report
}

async fn until(sink: &super::tests::Recording, frames: usize) {
    for _ in 0..20_000 {
        if sink.len() >= frames {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the child run never reached {frames} frames");
}

#[tokio::test]
async fn stopping_the_parent_cancels_the_child_and_releases_its_slot() {
    let ready = Arc::new(tokio::sync::Notify::new());
    let fixture = Fixture::new("parent-stop", Mode::Pending(Arc::clone(&ready)));
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("reviewer");
    let stop = async {
        ready.notified().await;
        fixture.cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(super::execute(&agent, 0, &call, &sink), stop);
    assert_eq!(report(outcome)["outcome"]["kind"], "cancelled");
    assert!(matches!(
        fixture.tasks.list("lifecycle")[0].state,
        TaskState::Stopped
    ));
}

#[tokio::test]
async fn stopping_the_child_does_not_cancel_the_parent() {
    let ready = Arc::new(tokio::sync::Notify::new());
    let fixture = Fixture::new("child-stop", Mode::Pending(Arc::clone(&ready)));
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("reviewer");
    let stop = async {
        ready.notified().await;
        let id = fixture.tasks.list("lifecycle")[0].id.clone();
        assert!(fixture.tasks.stop("lifecycle", &id));
    };
    let (outcome, ()) = tokio::join!(super::execute(&agent, 0, &call, &sink), stop);
    assert_eq!(report(outcome)["outcome"]["kind"], "cancelled");
    assert!(!fixture.cancel.is_cancelled());
}

#[tokio::test]
async fn a_provider_panic_is_an_agent_error_not_a_parent_panic() {
    let fixture = Fixture::new("provider-panic", Mode::Panic);
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("reviewer");
    let outcome = std::panic::AssertUnwindSafe(super::execute(&agent, 0, &call, &sink))
        .catch_unwind()
        .await;
    assert!(outcome.is_ok());
    assert_eq!(report(outcome.unwrap())["outcome"]["kind"], "failed");
    assert!(matches!(
        fixture.tasks.list("lifecycle")[0].state,
        TaskState::Exited { code: Some(1) }
    ));
}

#[tokio::test]
async fn a_provider_stream_error_fails_the_child_without_killing_the_parent() {
    let fixture = Fixture::new("provider-error", Mode::Fail);
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("tester");
    let outcome = super::execute(&agent, 0, &call, &sink).await;
    let report = report(outcome);
    assert_eq!(report["outcome"]["kind"], "failed");
    assert_eq!(report["outcome"]["error"]["code"], "network_unreachable");
    assert!(matches!(
        fixture.tasks.list("lifecycle")[0].state,
        TaskState::Exited { code: Some(1) }
    ));
    assert_eq!(sink.tool_results(), vec![("delegate".to_owned(), false)]);
}

#[tokio::test]
async fn an_unavailable_role_provider_is_reported_and_never_replaced_by_another_model() {
    let fixture = Fixture::refusing("provider-refused");
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("researcher");
    let report = report(super::execute(&agent, 0, &call, &sink).await);
    assert_eq!(report["outcome"]["kind"], "failed");
    assert!(
        report["outcome"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("role provider is disabled")
    );
    assert!(matches!(
        fixture.tasks.list("lifecycle")[0].state,
        TaskState::Exited { code: Some(1) }
    ));
}

#[tokio::test]
async fn a_child_cannot_start_another_child_even_when_it_calls_delegate() {
    let fixture = Fixture::new(
        "nested-delegation",
        Mode::Call {
            name: "delegate",
            arguments: r#"{"role":"reviewer","task":"Inspect the task without changing files."}"#,
        },
    );
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("implementer");
    let report = completed_report(super::execute(&agent, 0, &call, &sink).await);
    assert_eq!(report["outcome"]["kind"], "completed");
    assert_eq!(report["report"], "child report");
    assert_eq!(report["toolCalls"], 1);
    assert_eq!(fixture.tasks.list("lifecycle").len(), 1);
    assert!(
        sink.tool_results()
            .iter()
            .any(|(name, ok)| name == "delegate" && !ok)
    );
}

#[tokio::test]
async fn cancelling_the_parent_while_a_child_waits_for_approval_forgets_the_card() {
    let fixture = Fixture::new(
        "approval-cancel",
        Mode::Call {
            name: "write_file",
            arguments: r#"{"path":"written.txt","content":"changed"}"#,
        },
    );
    let agent = fixture.agent_with(PermissionMode::Ask);
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("implementer");
    let stop = async {
        until(&sink, 2).await;
        fixture
            .approvals
            .decide("lifecycle", "delegate-implementer", ToolDecision::Allow)
            .unwrap();
        until(&sink, 4).await;
        fixture.cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(super::execute(&agent, 0, &call, &sink), stop);
    assert_eq!(report(outcome)["outcome"]["kind"], "cancelled");
    assert!(!fixture.root.join("written.txt").exists());
    let id = fixture.tasks.list("lifecycle")[0].id.clone();
    assert!(
        fixture
            .approvals
            .decide(
                "lifecycle",
                &format!("{id}:child-call"),
                ToolDecision::Allow
            )
            .is_err()
    );
    assert!(matches!(
        fixture.tasks.list("lifecycle")[0].state,
        TaskState::Stopped
    ));
}

#[tokio::test]
async fn finished_records_of_another_session_do_not_block_a_child() {
    let fixture = Fixture::new("tasks-recycled", Mode::Answer);
    for index in 0..8 {
        let (id, _) = fixture.tasks.begin("elsewhere", &format!("shell {index}"));
        fixture.tasks.exit(&id, Some(0));
    }
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("reviewer");
    let report = completed_report(super::execute(&agent, 0, &call, &sink).await);
    assert_eq!(report["outcome"]["kind"], "completed");
    assert_eq!(fixture.tasks.list("lifecycle").len(), 1);
}

#[tokio::test]
async fn a_turn_can_run_many_children_one_after_another() {
    let fixture = Fixture::new("many-children", Mode::Answer);
    let agent = fixture.agent();
    let call = super::runtime_tests::call("reviewer");
    for _ in 0..12 {
        let sink = super::tests::Recording::default();
        let report = completed_report(super::execute(&agent, 0, &call, &sink).await);
        assert_eq!(report["outcome"]["kind"], "completed");
    }
}

#[tokio::test]
async fn a_parent_session_grant_does_not_let_a_child_skip_its_approval() {
    let fixture = Fixture::new(
        "grant-parent",
        Mode::Call {
            name: "run_shell",
            arguments: r#"{"command":"echo child"}"#,
        },
    );
    fixture.approvals.allow("lifecycle", "delegate");
    fixture.approvals.allow("lifecycle", "run_shell");
    let agent = fixture.agent_with(PermissionMode::Ask);
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("implementer");
    let (outcome, ()) = tokio::join!(
        super::execute(&agent, 0, &call, &sink),
        decide_child_call(&fixture, ToolDecision::Deny)
    );
    completed_report(outcome);
    assert!(
        sink.tool_results()
            .contains(&("run_shell".to_owned(), false))
    );
}

#[tokio::test]
async fn a_child_session_grant_never_reaches_the_parent() {
    let fixture = Fixture::new(
        "grant-child",
        Mode::Call {
            name: "write_file",
            arguments: r#"{"path":"written.txt","content":"changed"}"#,
        },
    );
    fixture.approvals.allow("lifecycle", "delegate");
    let agent = fixture.agent_with(PermissionMode::Ask);
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("implementer");
    let (outcome, ()) = tokio::join!(
        super::execute(&agent, 0, &call, &sink),
        decide_child_call(&fixture, ToolDecision::AllowSession)
    );
    completed_report(outcome);
    assert!(fixture.root.join("written.txt").exists());
    assert!(!fixture.approvals.is_allowed("lifecycle", "write_file"));
}

async fn decide_child_call(fixture: &Fixture, decision: ToolDecision) {
    for _ in 0..20_000 {
        if let Some(task) = fixture.tasks.list("lifecycle").first()
            && fixture
                .approvals
                .decide("lifecycle", &format!("{}:child-call", task.id), decision)
                .is_ok()
        {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the child approval was never requested");
}

async fn approve_after_a_long_wait(fixture: &Fixture, sink: &super::tests::Recording) {
    until(sink, 2).await;
    fixture
        .approvals
        .decide("lifecycle", "delegate-implementer", ToolDecision::Allow)
        .unwrap();
    until(sink, 4).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    decide_child_call(fixture, ToolDecision::Allow).await;
}

#[tokio::test(start_paused = true)]
async fn waiting_for_a_child_approval_is_not_counted_as_active_time() {
    let started = tokio::time::Instant::now();
    let fixture = Fixture::new(
        "approval-wait",
        Mode::Call {
            name: "write_file",
            arguments: r#"{"path":"written.txt","content":"changed"}"#,
        },
    );
    let agent = fixture.agent_with(PermissionMode::Ask);
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("implementer");
    let (outcome, ()) = tokio::join!(
        super::execute(&agent, 0, &call, &sink),
        approve_after_a_long_wait(&fixture, &sink)
    );
    let report = completed_report(outcome);
    assert_eq!(report["outcome"]["kind"], "completed");
    assert_eq!(report["report"], "child report");
    assert!(started.elapsed() >= Duration::from_secs(600));
    assert!(report["activeMs"].as_u64().unwrap() < 1_000);
    assert_eq!(
        std::fs::read_to_string(fixture.root.join("written.txt")).unwrap(),
        "changed"
    );
    assert!(matches!(
        fixture.tasks.list("lifecycle")[0].state,
        TaskState::Exited { code: Some(0) }
    ));
}

#[tokio::test]
async fn a_child_run_gets_no_learning_tool_and_no_injected_records_and_cannot_write_one() {
    let (mut fixture, seen) = Fixture::recording(
        "child-learning",
        Mode::Call {
            name: "record_learning",
            arguments: r#"{"kind":"rule","text":"CHILD_WRITTEN_RULE","taskKind":"*","evidence":"child"}"#,
        },
    );
    let recorder = Arc::new(Recorder::new(&fixture.root, "*".to_owned(), None));
    let store = bh_router::FeedbackStore::open(&fixture.root).unwrap();
    let accepted = recorder
        .record(
            crate::learning::draft(
                r#"{"kind":"rule","text":"ACCEPTED_PROJECT_RULE","taskKind":"*","evidence":"seed"}"#,
            )
            .unwrap(),
        )
        .unwrap();
    store
        .set_status(&accepted.id, bh_router::RecordStatus::Accepted)
        .unwrap();
    fixture.learn_into(Arc::clone(&recorder));
    let agent = fixture.agent();
    let sink = super::tests::Recording::default();
    let call = super::runtime_tests::call("tester");
    let report = completed_report(super::execute(&agent, 0, &call, &sink).await);
    assert_eq!(report["outcome"]["kind"], "completed");
    assert!(
        sink.tool_results()
            .iter()
            .any(|(name, ok)| name == "record_learning" && !ok)
    );
    let records = store.records().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].text, "ACCEPTED_PROJECT_RULE");
    for request in seen.lock().unwrap().iter() {
        assert!(
            request
                .tools
                .iter()
                .all(|tool| tool.name != "record_learning")
        );
        let rendered = format!("{:?}", request.system);
        assert!(!rendered.contains("ACCEPTED_PROJECT_RULE"));
        assert!(!rendered.contains("Accepted project notes"));
        assert!(!rendered.contains("record_learning"));
    }
}
