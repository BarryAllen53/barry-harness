#![allow(clippy::needless_pass_by_value)]

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

use bh_config::ProjectEntry;
use bh_router::{Draft, FeedbackStore, LearningRecord, RecordKind, RecordStatus, RunSummary};
use bh_types::{
    ErrorCode, ToolOrigin, ToolSpec,
    ipc::{CloseReason, ErrorEnvelope, RequestUsage},
};
use tauri::State;

use crate::commands::AppState;

const GIT_STATUS_TIMEOUT: Duration = Duration::from_secs(3);

pub fn spec() -> ToolSpec {
    ToolSpec {
        name: "record_learning".to_owned(),
        origin: ToolOrigin::Builtin,
        description: "Offer one short project rule or workflow template as a pending suggestion. The user accepts or rejects it in the Trio settings and only accepted notes are used later. Record it after verification, with the evidence the rule rests on. Text and evidence are limited to 500 characters; steps are limited to 8 items of 500 characters.".to_owned(),
        input_schema: serde_json::value::RawValue::from_string(r#"{"type":"object","properties":{"kind":{"type":"string","enum":["rule","workflow"],"description":"A rule or a workflow template."},"text":{"type":"string","minLength":1,"maxLength":500,"description":"The rule or workflow summary."},"steps":{"type":"array","items":{"type":"string","minLength":1,"maxLength":500},"maxItems":8,"description":"Workflow steps, at most 8."},"taskKind":{"type":"string","enum":["quick-fix","feature","research","docs","release","*"],"description":"Task kind the record applies to; * means every kind."},"phase":{"type":"string","enum":["spec","plan","execute","verify","ship"],"description":"Trio phase the record applies to."},"evidence":{"type":"string","minLength":1,"maxLength":500,"description":"Evidence the record rests on."}},"required":["kind","text","taskKind","evidence"],"additionalProperties":false}"#.to_owned()).expect("the learning schema is valid JSON"),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Arguments {
    kind: String,
    text: String,
    #[serde(default)]
    steps: Vec<String>,
    task_kind: String,
    #[serde(default)]
    phase: Option<String>,
    evidence: String,
}

pub fn draft(arguments: &str) -> Result<Draft, String> {
    let arguments: Arguments = serde_json::from_str(arguments)
        .map_err(|_| "The record_learning tool needs a kind, a text, a task kind and evidence.")?;
    let kind = match arguments.kind.as_str() {
        "rule" => RecordKind::Rule,
        "workflow" => RecordKind::Workflow,
        _ => return Err("A learning record is either a rule or a workflow.".to_owned()),
    };
    if arguments.task_kind != "*" && bh_router::TaskKind::parse(&arguments.task_kind).is_none() {
        return Err("That is not a task kind Barry knows.".to_owned());
    }
    if arguments
        .phase
        .as_deref()
        .is_some_and(|phase| !["spec", "plan", "execute", "verify", "ship"].contains(&phase))
    {
        return Err("That is not a Trio phase.".to_owned());
    }
    Ok(Draft {
        kind,
        text: arguments.text,
        steps: arguments.steps,
        task_kind: arguments.task_kind,
        phase: arguments.phase,
        evidence: arguments.evidence,
    })
}

pub struct Recorder {
    project: PathBuf,
    task_kind: String,
    phase: Option<String>,
}

pub struct Facts {
    pub run_id: String,
    pub role: Option<String>,
    pub close: CloseReason,
    pub model_calls: Option<u64>,
    pub tool_calls: Option<u64>,
    pub active_ms: Option<u64>,
    pub usages: Vec<RequestUsage>,
    pub working_tree_changes: Option<u64>,
}

impl Recorder {
    pub fn new(project: &Path, task_kind: String, phase: Option<String>) -> Self {
        Self {
            project: project.to_path_buf(),
            task_kind,
            phase,
        }
    }

    pub fn record(&self, draft: Draft) -> Result<LearningRecord, String> {
        let store =
            FeedbackStore::open(&self.project).map_err(|error| error.message().to_owned())?;
        store
            .record_learning(draft)
            .map_err(|error| error.message().to_owned())
    }

    pub fn summary(&self, facts: Facts) -> RunSummary {
        let (input_tokens, output_tokens) = tokens(&facts.usages);
        RunSummary {
            run_id: facts.run_id,
            role: facts.role,
            task_kind: self.task_kind.clone(),
            phase: self.phase.clone(),
            outcome: outcome(&facts.close).to_owned(),
            model_calls: facts.model_calls,
            tool_calls: facts.tool_calls,
            active_ms: facts.active_ms,
            input_tokens,
            output_tokens,
            working_tree_changes: facts.working_tree_changes,
            recorded_at: bh_router::feedback::now(),
        }
    }

    pub fn run(&self, summary: RunSummary) {
        let result = FeedbackStore::open(&self.project).and_then(|store| store.record_run(summary));
        if let Err(error) = result {
            tracing::warn!(%error, "a run summary was not saved");
        }
    }
}

pub fn outcome(close: &CloseReason) -> &'static str {
    match close {
        CloseReason::Completed { .. } => "completed",
        CloseReason::Cancelled => "cancelled",
        CloseReason::Failed { .. } => "failed",
    }
}

pub fn tokens(usages: &[RequestUsage]) -> (Option<u64>, Option<u64>) {
    if usages.is_empty() {
        return (None, None);
    }
    usages
        .iter()
        .try_fold((0_u64, 0_u64), |(input, output), request| {
            request.usage.map(|usage| {
                (
                    input.saturating_add(usage.total_input()),
                    output.saturating_add(usage.output_tokens),
                )
            })
        })
        .map_or((None, None), |(input, output)| (Some(input), Some(output)))
}

pub async fn working_tree(project: &Path) -> Option<BTreeSet<String>> {
    working_tree_within(project, GIT_STATUS_TIMEOUT).await
}

fn status_command(project: &Path) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    bh_process::quiet(&mut command)
        .arg("-C")
        .arg(project)
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain",
            "--untracked-files=normal",
        ])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    command
}

async fn working_tree_within(project: &Path, limit: Duration) -> Option<BTreeSet<String>> {
    let status = status_command(project).output();
    let output = match tokio::time::timeout(limit, status).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            tracing::debug!(%error, "git status could not run");
            return None;
        }
        Err(_) => {
            tracing::debug!("git status did not finish in time");
            return None;
        }
    };
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let paths: BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.get(3..))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect();
    Some(paths)
}

pub fn changed(before: Option<&BTreeSet<String>>, after: Option<&BTreeSet<String>>) -> Option<u64> {
    let (before, after) = (before?, after?);
    Some(u64::try_from(after.difference(before).count()).unwrap_or(u64::MAX))
}

fn envelope(message: &str) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::InvalidRequest,
        message: message.to_owned(),
        retryable: false,
        user_action: ErrorCode::InvalidRequest.user_action(),
        request_id: None,
        correlation_id: "learning".to_owned(),
    }
}

fn configured_store(
    projects: &[ProjectEntry],
    requested: &str,
) -> Result<FeedbackStore, ErrorEnvelope> {
    let refused = || envelope("That folder is not one of your projects.");
    let requested = Path::new(requested).canonicalize().map_err(|_| refused())?;
    let root = projects
        .iter()
        .filter_map(|project| Path::new(&project.path).canonicalize().ok())
        .find(|root| *root == requested)
        .ok_or_else(refused)?;
    FeedbackStore::open(&root).map_err(|error| envelope(error.message()))
}

fn list(projects: &[ProjectEntry], requested: &str) -> Result<Vec<LearningRecord>, ErrorEnvelope> {
    configured_store(projects, requested)?
        .records()
        .map_err(|error| envelope(error.message()))
}

fn decide(
    projects: &[ProjectEntry],
    requested: &str,
    id: &str,
    status: &str,
) -> Result<LearningRecord, ErrorEnvelope> {
    let status = match RecordStatus::parse(status) {
        Some(status @ (RecordStatus::Accepted | RecordStatus::Rejected)) => status,
        Some(RecordStatus::Pending) | None => {
            return Err(envelope("A learning record is accepted or rejected."));
        }
    };
    configured_store(projects, requested)?
        .set_status(id, status)
        .map_err(|error| envelope(error.message()))
}

#[tauri::command(async)]
pub fn learning_list(
    state: State<'_, AppState>,
    project: String,
) -> Result<Vec<LearningRecord>, ErrorEnvelope> {
    list(&state.settings().projects, &project)
}

#[tauri::command(async)]
pub fn learning_decide(
    state: State<'_, AppState>,
    project: String,
    id: String,
    status: String,
) -> Result<LearningRecord, ErrorEnvelope> {
    decide(&state.settings().projects, &project, &id, &status)
}

pub fn turn(
    settings: &bh_config::Settings,
    project: Option<&Path>,
    message: &str,
) -> Option<std::sync::Arc<Recorder>> {
    let project = project.filter(|_| settings.trio.enabled && settings.trio.learning_enabled)?;
    let kind = bh_router::classify(message).map_or("*".to_owned(), |kind| kind.name().to_owned());
    let phase = bh_router::current_phase(project).map(|phase| phase.name().to_owned());
    Some(std::sync::Arc::new(Recorder::new(project, kind, phase)))
}

pub fn extraction(
    project: &Path,
    settings: &bh_config::Settings,
    installed: &[String],
) -> Option<bh_types::SystemSegment> {
    if !settings.trio.enabled || !settings.trio.learning_enabled || !bh_router::verified(project) {
        return None;
    }
    let mut text = "The recorded verification for this project passed. If this turn settled a durable project rule or workflow a later task should follow, call record_learning once with the rule, its task kind, its phase and the evidence it rests on. Never copy chat text, tool output, file contents or credentials into a record, and do not call the tool when nothing durable came out of the turn.".to_owned();
    if let Some(skill) = installed
        .iter()
        .find(|name| name.to_ascii_lowercase().contains("learning"))
    {
        text = format!(
            "{text} The installed {skill} skill describes this project's learning format; follow it if its instructions are available."
        );
    }
    Some(bh_types::SystemSegment {
        text,
        stability: bh_types::Stability::Project,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        time::Duration,
    };

    use bh_config::ProjectEntry;
    use bh_router::{LearningRecord, RecordKind};
    use bh_types::{
        StopReason, Usage,
        ipc::{CloseReason, RequestUsage},
    };

    use super::{
        Facts, Recorder, changed, decide, draft, list, outcome, tokens, working_tree,
        working_tree_within,
    };

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("bh-learning-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn configured(paths: &[&PathBuf]) -> Vec<ProjectEntry> {
        paths
            .iter()
            .enumerate()
            .map(|(index, path)| ProjectEntry {
                id: format!("project-{index}"),
                name: format!("Project {index}"),
                path: path.display().to_string(),
            })
            .collect()
    }

    #[cfg(unix)]
    fn link(target: &Path, alias: &Path) {
        std::os::unix::fs::symlink(target, alias).unwrap();
    }

    #[cfg(windows)]
    fn link(target: &Path, alias: &Path) {
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(alias)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_tool_call_becomes_a_pending_rule() {
        let draft = draft(r#"{"kind":"rule","text":"Run the focused suite first.","taskKind":"feature","evidence":"cargo test -p bh-router"}"#).unwrap();
        assert_eq!(draft.kind, RecordKind::Rule);
        assert_eq!(draft.task_kind, "feature");
        assert_eq!(draft.phase, None);
        assert_eq!(draft.steps, Vec::<String>::new());
    }

    #[test]
    fn a_hidden_or_unknown_argument_is_refused() {
        assert!(
            draft(
                r#"{"kind":"rule","text":"x","taskKind":"feature","evidence":"e","hidden":true}"#
            )
            .is_err()
        );
        assert!(draft(r#"{"kind":"law","text":"x","taskKind":"feature","evidence":"e"}"#).is_err());
        assert!(
            draft(r#"{"kind":"rule","text":"x","taskKind":"everything","evidence":"e"}"#).is_err()
        );
        assert!(draft("not json").is_err());
    }

    #[test]
    fn a_recorded_rule_stays_pending_until_the_user_decides() {
        let project = scratch("pending");
        let recorder = Recorder::new(&project, "feature".to_owned(), Some("execute".to_owned()));
        let record = recorder
            .record(draft(r#"{"kind":"workflow","text":"Ship a release.","steps":["update the changelog","tag the build"],"taskKind":"release","phase":"ship","evidence":"cargo test"}"#).unwrap())
            .unwrap();
        assert_eq!(record.status, bh_router::RecordStatus::Pending);
        assert_eq!(record.steps.len(), 2);
        let projects = configured(&[&project]);
        let requested = project.display().to_string();
        let listed = list(&projects, &requested).unwrap();
        assert_eq!(listed.len(), 1);
        let decided = decide(&projects, &requested, &record.id, "accepted").unwrap();
        assert_eq!(decided.status, bh_router::RecordStatus::Accepted);
        assert!(decide(&projects, &requested, &record.id, "maybe").is_err());
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_decision_needs_a_known_record_and_a_final_status() {
        let project = scratch("decide");
        let record = Recorder::new(&project, "feature".to_owned(), None)
            .record(
                draft(r#"{"kind":"rule","text":"Keep it short.","taskKind":"feature","evidence":"e"}"#)
                    .unwrap(),
            )
            .unwrap();
        let projects = configured(&[&project]);
        let requested = project.display().to_string();
        assert!(decide(&projects, &requested, &record.id, "pending").is_err());
        assert!(decide(&projects, &requested, "no-such-record", "accepted").is_err());
        assert_eq!(
            list(&projects, &requested).unwrap()[0].status,
            bh_router::RecordStatus::Pending
        );
        let rejected = decide(&projects, &requested, &record.id, "rejected").unwrap();
        assert_eq!(rejected.status, bh_router::RecordStatus::Rejected);
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_path_outside_the_configured_projects_is_refused() {
        let project = scratch("configured");
        let outside = scratch("outside");
        Recorder::new(&outside, "feature".to_owned(), None)
            .record(
                draft(r#"{"kind":"rule","text":"x","taskKind":"feature","evidence":"e"}"#).unwrap(),
            )
            .unwrap();
        let projects = configured(&[&project]);
        let record_id = bh_router::FeedbackStore::open(&outside)
            .unwrap()
            .records()
            .unwrap()[0]
            .id
            .clone();
        let requested = outside.display().to_string();
        assert!(list(&projects, &requested).is_err());
        assert!(decide(&projects, &requested, &record_id, "accepted").is_err());
        assert!(list(&projects, "").is_err());
        assert!(list(&[], &project.display().to_string()).is_err());
        assert!(list(&projects, &project.join("missing").display().to_string()).is_err());
        let escaping = project.join("..").join(outside.file_name().unwrap());
        assert!(list(&projects, &escaping.display().to_string()).is_err());
        std::fs::remove_dir_all(project).ok();
        std::fs::remove_dir_all(outside).ok();
    }

    #[test]
    fn a_path_that_resolves_to_a_configured_project_is_allowed() {
        let project = scratch("resolved");
        let nested = project.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let projects = configured(&[&project]);
        let dotted = nested.join("..");
        assert_eq!(
            list(&projects, &dotted.display().to_string()).unwrap(),
            Vec::<LearningRecord>::new()
        );
        let linked = scratch("linked").join("alias");
        link(&project, &linked);
        assert_eq!(
            list(&projects, &linked.display().to_string()).unwrap(),
            Vec::<LearningRecord>::new()
        );
        let outside = scratch("link-outside");
        let stray = scratch("stray").join("alias");
        link(&outside, &stray);
        assert!(list(&projects, &stray.display().to_string()).is_err());
        std::fs::remove_dir_all(linked.parent().unwrap()).ok();
        std::fs::remove_dir_all(stray.parent().unwrap()).ok();
        std::fs::remove_dir_all(project).ok();
        std::fs::remove_dir_all(outside).ok();
    }

    #[test]
    fn a_recorded_call_without_a_readable_project_is_refused() {
        let project = scratch("missing");
        let recorder = Recorder::new(&project.join("gone"), "feature".to_owned(), None);
        assert!(
            recorder
                .record(
                    draft(r#"{"kind":"rule","text":"x","taskKind":"feature","evidence":"e"}"#)
                        .unwrap()
                )
                .is_err()
        );
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn missing_usage_is_unknown_and_reported_usage_is_summed() {
        assert_eq!(tokens(&[]), (None, None));
        assert_eq!(tokens(&[RequestUsage::default()]), (None, None));
        let usage = Usage {
            input_tokens: 10,
            output_tokens: 5,
            ..Usage::default()
        };
        let reported = RequestUsage {
            totals: None,
            cache: None,
            usage: Some(usage),
            context: None,
        };
        assert_eq!(
            tokens(&[reported.clone(), reported.clone()]),
            (Some(20), Some(10))
        );
        assert_eq!(
            tokens(&[reported.clone(), RequestUsage::default(), reported]),
            (None, None)
        );
    }

    #[test]
    fn the_outcome_name_is_short_and_stable() {
        assert_eq!(outcome(&CloseReason::Cancelled), "cancelled");
        assert_eq!(
            outcome(&CloseReason::Completed {
                stop_reason: StopReason::EndTurn
            }),
            "completed"
        );
        assert_eq!(
            outcome(&CloseReason::Failed {
                error: crate::errors::invalid_request("stopped", "test")
            }),
            "failed"
        );
    }

    #[test]
    fn only_work_tree_paths_that_appeared_during_the_run_are_counted() {
        let before: std::collections::BTreeSet<String> =
            ["src/a.rs".to_owned()].into_iter().collect();
        let after: std::collections::BTreeSet<String> =
            ["src/a.rs".to_owned(), "src/b.rs".to_owned()]
                .into_iter()
                .collect();
        assert_eq!(changed(Some(&before), Some(&after)), Some(1));
        assert_eq!(changed(None, Some(&after)), None);
        assert_eq!(changed(Some(&before), None), None);
    }

    #[test]
    fn git_status_takes_no_optional_locks_and_skips_the_fsmonitor() {
        let command = super::status_command(Path::new("repo"));
        let command = command.as_std();
        assert_eq!(command.get_program(), "git");
        let arguments: Vec<_> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            arguments,
            [
                "-C",
                "repo",
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain",
                "--untracked-files=normal",
            ]
        );
    }

    #[tokio::test]
    async fn a_folder_outside_git_has_an_unknown_work_tree() {
        let project = scratch("git");
        assert_eq!(working_tree(&project).await, None);
        std::fs::remove_dir_all(project).ok();
    }

    #[tokio::test]
    async fn a_git_status_that_runs_out_of_time_is_unknown() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(working_tree_within(repository, Duration::ZERO).await, None);
        assert!(
            working_tree_within(repository, Duration::from_secs(60))
                .await
                .is_some()
        );
    }

    #[test]
    fn extraction_is_offered_only_after_a_recorded_verification() {
        let project = scratch("extract");
        let settings = bh_config::Settings::default();
        assert!(super::extraction(&project, &settings, &[]).is_none());
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        bh_router::record_test_result(&project, Some("cargo test")).unwrap();
        let segment = super::extraction(&project, &settings, &[]).unwrap();
        assert!(segment.text.contains("record_learning"));
        assert!(!segment.text.contains("skill describes"));
        let named = super::extraction(&project, &settings, &["gsd-learning".to_owned()]).unwrap();
        assert!(named.text.contains("gsd-learning"));
        let mut off = settings.clone();
        off.trio.learning_enabled = false;
        assert!(super::extraction(&project, &off, &[]).is_none());
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_run_summary_keeps_the_parent_and_child_usage_apart() {
        let project = scratch("summary");
        let recorder = Recorder::new(&project, "feature".to_owned(), None);
        let summary = recorder.summary(Facts {
            run_id: "task-2".to_owned(),
            role: Some("reviewer".to_owned()),
            close: CloseReason::Completed {
                stop_reason: StopReason::EndTurn,
            },
            model_calls: Some(2),
            tool_calls: Some(3),
            active_ms: Some(1_500),
            usages: vec![RequestUsage::default()],
            working_tree_changes: None,
        });
        recorder.run(summary);
        let runs = bh_router::FeedbackStore::open(&project)
            .unwrap()
            .runs()
            .unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].role.as_deref(), Some("reviewer"));
        assert_eq!(runs[0].input_tokens, None);
        assert_eq!(runs[0].model_calls, Some(2));
        assert_eq!(runs[0].working_tree_changes, None);
        std::fs::remove_dir_all(project).ok();
    }

    mod flow {
        use std::{path::Path, sync::Mutex};

        use bh_config::Settings;
        use bh_provider::{
            CacheCapabilities, CacheMode, CachePlan, Provider, ProviderCapabilities, ProviderError,
            ProviderEvent, ProviderRequest, ProviderStream, ReasoningConfig, ReasoningDisplay,
        };
        use bh_router::{FeedbackStore, RecordStatus};
        use bh_types::{
            ContentBlock, Effort, JsonText, Message, ProviderKind, Role, StopReason, SystemPrompt,
            TextBlock, ToolCallId, ToolResultPart, ToolUseBlock, Usage,
        };
        use futures_util::{StreamExt, future::BoxFuture};
        use tokio_util::sync::CancellationToken;

        use super::{configured, scratch};
        use crate::{
            agent::{self, Agent, AgentRun, PermissionMode},
            approvals::Approvals,
            learning::{Recorder, decide, draft, extraction, list, turn},
            run_context::RunContext,
            turn::FrameSink,
        };

        const ACCEPTED: &str = r#"{"kind":"rule","text":"ACCEPTED_NOTE_MARKER","taskKind":"*","evidence":"accepted evidence"}"#;
        const REJECTED: &str = r#"{"kind":"rule","text":"REJECTED_NOTE_MARKER","taskKind":"*","evidence":"rejected evidence"}"#;
        const PENDING: &str = r#"{"kind":"rule","text":"PENDING_NOTE_MARKER","taskKind":"*","evidence":"pending evidence"}"#;

        struct Offering {
            arguments: Vec<&'static str>,
            requests: Mutex<Vec<ProviderRequest>>,
        }

        impl Offering {
            fn new(arguments: Vec<&'static str>) -> Self {
                Self {
                    arguments,
                    requests: Mutex::new(Vec::new()),
                }
            }

            fn systems(&self) -> Vec<String> {
                self.requests
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|request| format!("{:?}", request.system))
                    .collect()
            }
        }

        impl Provider for Offering {
            fn kind(&self) -> ProviderKind {
                ProviderKind::Anthropic
            }

            fn capabilities(&self, _model: &str) -> ProviderCapabilities {
                ProviderCapabilities {
                    context_window: Some(200_000),
                    max_output_tokens: 8_000,
                    efforts: Vec::new(),
                    reasoning_display: Vec::new(),
                    tools: true,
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
                request: ProviderRequest,
                _cancel: CancellationToken,
            ) -> BoxFuture<'_, Result<ProviderStream, ProviderError>> {
                let iteration = {
                    let mut requests = self.requests.lock().unwrap();
                    requests.push(request);
                    requests.len() - 1
                };
                let events = match self.arguments.get(iteration) {
                    Some(arguments) => vec![
                        Ok(ProviderEvent::BlockDone {
                            index: 0,
                            block: ContentBlock::ToolUse(ToolUseBlock {
                                call_id: ToolCallId::new(format!("offer-{iteration}")),
                                name: "record_learning".to_owned(),
                                arguments: JsonText::new((*arguments).to_owned()).unwrap(),
                                provider_item_id: None,
                            }),
                        }),
                        Ok(ProviderEvent::MessageStop {
                            stop_reason: StopReason::ToolUse,
                            raw_stop: None,
                            usage: Usage::default(),
                        }),
                    ],
                    None => vec![
                        Ok(ProviderEvent::BlockDone {
                            index: 0,
                            block: ContentBlock::Text(TextBlock {
                                text: "done".to_owned(),
                            }),
                        }),
                        Ok(ProviderEvent::MessageStop {
                            stop_reason: StopReason::EndTurn,
                            raw_stop: None,
                            usage: Usage::default(),
                        }),
                    ],
                };
                Box::pin(async move { Ok(futures_util::stream::iter(events).boxed()) })
            }
        }

        struct Silent;

        impl FrameSink for Silent {
            fn send(&self, _frame: bh_types::ipc::StreamFrame) -> Result<(), String> {
                Ok(())
            }
        }

        async fn main_turn(
            project: &Path,
            settings: &Settings,
            message: &str,
            provider: &Offering,
        ) -> AgentRun {
            let mut context = RunContext::root("main-turn".to_owned());
            context.learning = turn(settings, Some(project), message);
            let kind = bh_router::classify(message).map_or("*", |kind| kind.name());
            let phase = bh_router::current_phase(project).map(bh_router::Phase::name);
            let mut system = SystemPrompt::default();
            if let Some(segment) = bh_router::feedback::guidance(project, settings, kind, phase) {
                system.segments.push(segment);
            }
            if let Some(segment) = extraction(project, settings, &[]) {
                system.segments.push(segment);
            }
            let request = ProviderRequest {
                model: "model".to_owned(),
                system,
                messages: vec![Message {
                    role: Role::User,
                    blocks: vec![ContentBlock::Text(TextBlock {
                        text: message.to_owned(),
                    })],
                    origin: None,
                }],
                tools: Vec::new(),
                max_output_tokens: 1_000,
                reasoning: ReasoningConfig {
                    effort: Effort::None,
                    display: ReasoningDisplay::Summarized,
                },
                cache: CachePlan::default(),
            };
            let approvals = Approvals::default();
            let agent = Agent {
                session: "flow",
                project: Some(project),
                permission: PermissionMode::Allow,
                shell: bh_tools::Shell::Auto,
                review: None,
                approvals: &approvals,
                cancel: CancellationToken::new(),
                correlation: "flow",
                store: None,
                tasks: None,
                todos: None,
                extensions: None,
                text_tools: false,
                run: Some(&context),
            };
            let renew: agent::Renew = Box::new(|| Box::pin(async { None }));
            agent::run(provider, request, &agent, &Silent, &renew).await
        }

        fn failed_tool_results(run: &AgentRun) -> usize {
            run.messages
                .iter()
                .flat_map(|message| &message.blocks)
                .filter(
                    |block| matches!(block, ContentBlock::ToolResult(result) if result.is_error),
                )
                .count()
        }

        fn tool_result_texts(run: &AgentRun) -> Vec<String> {
            run.messages
                .iter()
                .flat_map(|message| &message.blocks)
                .filter_map(|block| match block {
                    ContentBlock::ToolResult(result) => match result.content.first() {
                        Some(ToolResultPart::Text { text }) => Some(text.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect()
        }

        #[tokio::test]
        async fn offering_a_known_learning_again_reports_its_real_status() {
            let project = scratch("flow-duplicate");
            let settings = Settings::default();
            let recorder = Recorder::new(&project, "*".to_owned(), None);
            let store = FeedbackStore::open(&project).unwrap();
            let accepted = recorder.record(draft(ACCEPTED).unwrap()).unwrap();
            store
                .set_status(&accepted.id, RecordStatus::Accepted)
                .unwrap();
            let rejected = recorder.record(draft(REJECTED).unwrap()).unwrap();
            store
                .set_status(&rejected.id, RecordStatus::Rejected)
                .unwrap();
            let pending = recorder.record(draft(PENDING).unwrap()).unwrap();
            let provider = Offering::new(vec![ACCEPTED, REJECTED, PENDING]);
            let run = main_turn(&project, &settings, "Add a feature", &provider).await;
            assert_eq!(failed_tool_results(&run), 0);
            let texts = tool_result_texts(&run);
            assert_eq!(texts.len(), 3);
            assert!(texts[0].contains(&accepted.id), "{}", texts[0]);
            assert!(texts[0].contains("already accepted"), "{}", texts[0]);
            assert!(!texts[0].contains("pending"), "{}", texts[0]);
            assert!(texts[1].contains(&rejected.id), "{}", texts[1]);
            assert!(texts[1].contains("already rejected"), "{}", texts[1]);
            assert!(!texts[1].contains("pending"), "{}", texts[1]);
            assert!(texts[2].contains(&pending.id), "{}", texts[2]);
            assert!(texts[2].contains("pending project note"), "{}", texts[2]);
            assert_eq!(store.records().unwrap().len(), 3);
            std::fs::remove_dir_all(project).ok();
        }

        fn id_of(project: &Path, marker: &str) -> String {
            FeedbackStore::open(project)
                .unwrap()
                .records()
                .unwrap()
                .into_iter()
                .find(|record| record.text == marker)
                .unwrap()
                .id
        }

        fn verified(project: &Path) {
            bh_router::save_state(
                project,
                &bh_router::PhaseState {
                    phase: bh_router::Phase::Execute,
                    specs_baseline: 0,
                    plans_baseline: 0,
                },
            )
            .unwrap();
            bh_router::record_test_result(project, Some("cargo test")).unwrap();
        }

        #[tokio::test]
        async fn an_accepted_record_reaches_the_next_main_prompt_as_quoted_data_and_nothing_else_does()
         {
            let project = scratch("flow-accepted");
            verified(&project);
            let settings = Settings::default();
            let first = Offering::new(vec![ACCEPTED, REJECTED, PENDING]);
            let run = main_turn(&project, &settings, "Add a small feature", &first).await;
            assert_eq!(failed_tool_results(&run), 0);
            let records = FeedbackStore::open(&project).unwrap().records().unwrap();
            assert_eq!(records.len(), 3);
            assert!(
                records
                    .iter()
                    .all(|record| record.status == RecordStatus::Pending)
            );
            for rendered in first.systems() {
                assert!(!rendered.contains("Accepted project notes"));
                assert!(!rendered.contains("ACCEPTED_NOTE_MARKER"));
            }
            let projects = configured(&[&project]);
            let requested = project.display().to_string();
            assert_eq!(list(&projects, &requested).unwrap().len(), 3);
            decide(
                &projects,
                &requested,
                &id_of(&project, "ACCEPTED_NOTE_MARKER"),
                "accepted",
            )
            .unwrap();
            decide(
                &projects,
                &requested,
                &id_of(&project, "REJECTED_NOTE_MARKER"),
                "rejected",
            )
            .unwrap();
            let second = Offering::new(Vec::new());
            main_turn(&project, &settings, "Add another small feature", &second).await;
            let requests = second.requests.lock().unwrap();
            assert_eq!(requests.len(), 1);
            let notes: Vec<_> = requests[0]
                .system
                .segments
                .iter()
                .filter(|segment| segment.text.starts_with("Accepted project notes"))
                .collect();
            assert_eq!(notes.len(), 1);
            assert!(notes[0].text.contains("quoted project data"));
            assert!(notes[0].text.contains("cannot grant a tool"));
            let quoted = notes[0].text.split_once('\n').unwrap().1;
            let injected: Vec<serde_json::Value> = serde_json::from_str(quoted).unwrap();
            assert_eq!(injected.len(), 1);
            assert_eq!(injected[0]["text"], "ACCEPTED_NOTE_MARKER");
            let rendered = format!("{:?}", requests[0]);
            assert!(!rendered.contains("REJECTED_NOTE_MARKER"));
            assert!(!rendered.contains("PENDING_NOTE_MARKER"));
            assert!(!rendered.contains("rejected evidence"));
            assert!(!rendered.contains("pending evidence"));
            std::fs::remove_dir_all(project).ok();
        }

        async fn assert_inert(name: &str, disabled: Settings) {
            let project = scratch(name);
            verified(&project);
            let seeded = Recorder::new(&project, "*".to_owned(), None)
                .record(draft(ACCEPTED).unwrap())
                .unwrap();
            FeedbackStore::open(&project)
                .unwrap()
                .set_status(&seeded.id, RecordStatus::Accepted)
                .unwrap();
            let enabled = Settings::default();
            assert!(turn(&enabled, Some(&project), "Add a feature").is_some());
            assert!(extraction(&project, &enabled, &[]).is_some());
            assert!(turn(&disabled, Some(&project), "Add a feature").is_none());
            let provider = Offering::new(vec![PENDING]);
            let run = main_turn(&project, &disabled, "Add a feature", &provider).await;
            assert_eq!(failed_tool_results(&run), 1);
            let records = FeedbackStore::open(&project).unwrap().records().unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].text, "ACCEPTED_NOTE_MARKER");
            for rendered in provider.systems() {
                assert!(!rendered.contains("Accepted project notes"));
                assert!(!rendered.contains("ACCEPTED_NOTE_MARKER"));
                assert!(!rendered.contains("PENDING_NOTE_MARKER"));
                assert!(!rendered.contains("The recorded verification"));
            }
            std::fs::remove_dir_all(project).ok();
        }

        #[tokio::test]
        async fn with_learning_off_nothing_is_recorded_or_injected() {
            let mut settings = Settings::default();
            settings.trio.learning_enabled = false;
            assert_inert("flow-learning-off", settings).await;
        }

        #[tokio::test]
        async fn with_trio_off_nothing_is_recorded_or_injected() {
            let mut settings = Settings::default();
            settings.trio.enabled = false;
            assert_inert("flow-trio-off", settings).await;
        }
    }
}
