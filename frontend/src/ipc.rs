use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use bh_types::{
    ErrorCode,
    ipc::{ErrorEnvelope, StreamFrame},
};
use leptos::{
    prelude::{request_animation_frame, set_timeout},
    task::spawn_local,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;

use crate::logic::{
    channel_order::Packet,
    frame_batch::{FrameBatch, TimedFrame},
    frame_stream::FrameStream,
};

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = ["window", "__TAURI_INTERNALS__"], js_name = invoke, catch)]
    fn tauri_invoke(command: &str, payload: JsValue) -> Result<js_sys::Promise, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI_INTERNALS__"], js_name = transformCallback, catch)]
    fn transform_callback(callback: &js_sys::Function, once: bool) -> Result<u32, JsValue>;

    #[wasm_bindgen(js_namespace = ["window", "__TAURI_INTERNALS__"], js_name = unregisterCallback)]
    fn unregister_callback(id: u32);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendPromptArgs {
    session: String,
    prompt: String,
    attachments: Vec<bh_types::ipc::Attachment>,
    on_frame: String,
}

#[derive(Deserialize)]
struct ChannelPacket {
    index: u64,
    #[serde(default)]
    message: Option<StreamFrame>,
    #[serde(default)]
    end: bool,
}

struct Subscription {
    id: u32,
    _callback: Closure<dyn FnMut(JsValue)>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        unregister_callback(self.id);
    }
}

struct FrameRelay {
    batch: RefCell<FrameBatch>,
    sink: RefCell<Box<dyn FnMut(Vec<TimedFrame>)>>,
}

const FLUSH_FALLBACK: Duration = Duration::from_millis(80);
const GAP_TIMEOUT: Duration = Duration::from_secs(4);

impl FrameRelay {
    fn new(sink: impl FnMut(Vec<TimedFrame>) + 'static) -> Rc<Self> {
        Rc::new(Self {
            batch: RefCell::default(),
            sink: RefCell::new(Box::new(sink)),
        })
    }

    fn enqueue(self: &Rc<Self>, frames: Vec<StreamFrame>) {
        if self.batch.borrow_mut().push(frames, now_ms()) {
            let on_frame = Rc::clone(self);
            request_animation_frame(move || on_frame.flush());
            let on_timer = Rc::clone(self);
            set_timeout(move || on_timer.flush(), FLUSH_FALLBACK);
        }
    }

    fn flush(&self) {
        let frames = self.batch.borrow_mut().take();
        if !frames.is_empty() {
            (self.sink.borrow_mut())(frames);
        }
    }
}

pub async fn send_prompt(
    session: String,
    prompt: String,
    attachments: Vec<bh_types::ipc::Attachment>,
    on_frames: impl FnMut(Vec<TimedFrame>) + 'static,
) -> Result<(), ErrorEnvelope> {
    let relay = FrameRelay::new(on_frames);
    #[cfg(feature = "preview")]
    if crate::preview::streams_turns() {
        crate::preview::schedule_turn(&prompt, move |frame| relay.enqueue(vec![frame]));
        return Ok(());
    }
    let slot: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let stream = Rc::new(RefCell::new(FrameStream::default()));
    let gap_timer = Rc::new(Cell::new(false));
    let callback_slot = Rc::clone(&slot);
    let callback_relay = Rc::clone(&relay);
    let callback_stream = Rc::clone(&stream);
    let callback_gap = Rc::clone(&gap_timer);
    let callback = Closure::<dyn FnMut(JsValue)>::new(move |raw: JsValue| {
        let step = {
            let mut stream = callback_stream.borrow_mut();
            match serde_wasm_bindgen::from_value::<ChannelPacket>(raw) {
                Ok(ChannelPacket {
                    index,
                    message: Some(frame),
                    end: false,
                }) => stream.accept(index, Packet::Message(frame)),
                Ok(ChannelPacket {
                    index, end: true, ..
                }) => stream.accept(index, Packet::End),
                Ok(ChannelPacket { index, .. }) => {
                    report_error!("stream packet {index} carried no frame");
                    stream.malformed()
                }
                Err(error) => {
                    report_error!("malformed stream frame: {error}");
                    stream.malformed()
                }
            }
        };
        callback_relay.enqueue(step.frames);
        if step.wait_for_gap && !callback_gap.get() {
            callback_gap.set(true);
            let timer_stream = Rc::clone(&callback_stream);
            let timer_relay = Rc::clone(&callback_relay);
            let timer_slot = Rc::clone(&callback_slot);
            let timer_gap = Rc::clone(&callback_gap);
            set_timeout(
                move || {
                    timer_gap.set(false);
                    let step = timer_stream.borrow_mut().gap_expired();
                    timer_relay.enqueue(step.frames);
                    if step.ended
                        && let Some(subscription) = timer_slot.borrow_mut().take()
                    {
                        drop(subscription);
                    }
                },
                GAP_TIMEOUT,
            );
        }
        if step.ended
            && let Some(subscription) = callback_slot.borrow_mut().take()
        {
            set_timeout(move || drop(subscription), Duration::ZERO);
        }
    });
    let id = transform_callback(callback.as_ref().unchecked_ref(), false)
        .map_err(|raw| internal_error(&format!("{raw:?}")))?;
    *slot.borrow_mut() = Some(Subscription {
        id,
        _callback: callback,
    });
    let args = SendPromptArgs {
        session,
        prompt,
        attachments,
        on_frame: format!("__CHANNEL__:{id}"),
    };
    let result = invoke("send_prompt", &args).await;
    if result.is_err() {
        slot.borrow_mut().take();
    }
    relay.flush();
    result
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn now_ms() -> u64 {
    js_sys::Date::now().max(0.0) as u64
}

pub async fn steer_prompt(session: &str, prompt: &str) -> Result<(), ErrorEnvelope> {
    invoke_value(
        "steer_prompt",
        &serde_json::json!({ "session": session, "prompt": prompt }),
    )
    .await
}

pub async fn steer_cancel(session: &str) -> Result<(), ErrorEnvelope> {
    invoke("steer_cancel", &serde_json::json!({ "session": session })).await
}

pub async fn cancel_turn(session: String) -> Result<(), ErrorEnvelope> {
    invoke("cancel_turn", &serde_json::json!({ "session": session })).await
}

pub async fn turn_running(session: &str) -> Result<bool, ErrorEnvelope> {
    invoke_value("turn_running", &serde_json::json!({ "session": session })).await
}

#[derive(Deserialize, Clone)]
pub struct BackgroundJob {
    pub session: String,
    pub prompt: String,
    pub label: String,
}
#[derive(Deserialize)]
pub struct WorkflowReply {
    pub ready: Option<bool>,
    pub installable: Option<bool>,
    #[serde(default)]
    pub devices: Vec<(String, String)>,
    pub message: Option<String>,
    pub draft: Option<String>,
    pub prompt: Option<String>,
    pub watch: Option<bool>,
    #[serde(default)]
    pub copy: bool,
    #[serde(default)]
    pub jobs: Vec<BackgroundJob>,
}
pub async fn record_browser_voice(
    session: &str,
    seconds: u64,
) -> Result<WorkflowReply, ErrorEnvelope> {
    invoke_value(
        "workflow",
        &serde_json::json!({"session": session, "line": "/voice", "seconds": seconds}),
    )
    .await
}

pub async fn workflow(session: &str, line: &str) -> Result<WorkflowReply, ErrorEnvelope> {
    invoke_value(
        "workflow",
        &serde_json::json!({"session":session,"line":line}),
    )
    .await
}

pub async fn compact_session(
    session: &str,
) -> Result<bh_types::ipc::CompactOutcome, ErrorEnvelope> {
    invoke_value(
        "compact_session",
        &serde_json::json!({ "session": session }),
    )
    .await
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub project: Option<String>,
    pub updated_at: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub user_messages: usize,
    #[serde(default)]
    pub assistant_messages: usize,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub snippet: String,
    pub matches: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Tally {
    pub conversations: usize,
    pub messages: usize,
    pub answers: usize,
    pub tool_calls: usize,
    pub working_secs: i64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub requests: u64,
    #[serde(default)]
    pub cost_micros: u64,
    #[serde(default)]
    pub priced: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct ActiveDay {
    pub day: i64,
    pub messages: usize,
    pub working_secs: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConversationTokens {
    pub id: String,
    pub title: String,
    pub tokens: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ToolCount {
    pub name: String,
    pub count: usize,
    #[serde(default)]
    pub failed: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Activity {
    pub all: Tally,
    pub current: Option<Tally>,
    #[serde(default)]
    pub last_day_micros: u64,
    #[serde(default)]
    pub weeks: Vec<WeekSpend>,
    #[serde(default)]
    pub costly: Vec<ConversationCost>,
    pub days: Vec<ActiveDay>,
    pub top: Vec<ConversationTokens>,
    pub tools: Vec<ToolCount>,
    #[serde(default)]
    pub unused_tools: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct WeekSpend {
    pub monday: i64,
    pub cost_micros: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ConversationCost {
    pub id: String,
    pub title: String,
    pub cost_micros: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionView {
    pub id: String,
    #[serde(default)]
    pub project: Option<String>,
    pub messages: Vec<StoredMessage>,
    #[serde(default)]
    pub usage: Option<bh_types::ipc::RequestUsage>,
    #[serde(default)]
    pub throughput: Option<StoredThroughput>,
    #[serde(default)]
    pub pending_question: Option<PendingQuestion>,
    #[serde(default)]
    pub inbox: Vec<bh_types::ipc::AgentMessage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct StoredThroughput {
    pub tokens: u64,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PendingQuestion {
    pub call_id: String,
    pub questions: Vec<bh_types::ipc::QuestionPrompt>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StoredMessage {
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub blocks: Option<Vec<bh_types::ContentBlock>>,
    #[serde(default)]
    pub at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
    pub staged: bool,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub binary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCommit {
    pub hash: String,
    pub subject: String,
    pub when: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggedCommit {
    pub hash: String,
    pub subject: String,
    pub author: String,
    pub when: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitHistory {
    pub commits: Vec<LoggedCommit>,
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    pub path: String,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitDetail {
    pub commit: LoggedCommit,
    pub body: String,
    pub files: Vec<CommitFile>,
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub model: String,
    pub text: Option<String>,
    pub error: Option<String>,
    pub elapsed_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_micros: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBranch {
    pub name: String,
    pub current: bool,
    pub upstream: Option<String>,
    pub when: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRemote {
    pub name: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceOverview {
    pub project: Option<String>,
    pub path: Option<String>,
    pub repository: bool,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub github: Option<String>,
    pub github_url: Option<String>,
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    pub branches: Vec<WorkspaceBranch>,
    pub remotes: Vec<WorkspaceRemote>,
    pub files: Vec<WorkspaceFile>,
    pub commits: Vec<WorkspaceCommit>,
    pub incomplete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDiff {
    pub text: String,
    pub truncated: bool,
}

pub async fn workspace_overview(session: &str) -> Result<WorkspaceOverview, ErrorEnvelope> {
    invoke_value(
        "workspace_overview",
        &serde_json::json!({ "session": session }),
    )
    .await
}

pub async fn workspace_checkout(
    session: &str,
    branch: &str,
) -> Result<WorkspaceOverview, ErrorEnvelope> {
    invoke_value(
        "workspace_checkout",
        &serde_json::json!({ "session": session, "branch": branch }),
    )
    .await
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PublishRequest {
    Commit {
        message: String,
        paths: Vec<String>,
        branch: Option<String>,
    },
    Push,
    Pull,
    PullRequest {
        title: String,
        body: String,
        draft: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Published {
    pub overview: WorkspaceOverview,
    pub note: String,
    pub link: Option<String>,
}

pub async fn workspace_publish(
    session: &str,
    request: &PublishRequest,
) -> Result<Published, ErrorEnvelope> {
    invoke_value(
        "workspace_publish",
        &serde_json::json!({ "session": session, "request": request }),
    )
    .await
}

pub async fn message_figure(kind: &str, source: &str) -> Result<String, ErrorEnvelope> {
    invoke_value(
        "message_figure",
        &serde_json::json!({ "kind": kind, "source": source }),
    )
    .await
}

pub async fn message_picture(
    session: &str,
    path: &str,
) -> Result<bh_types::ImageBlock, ErrorEnvelope> {
    invoke_value(
        "message_picture",
        &serde_json::json!({ "session": session, "path": path }),
    )
    .await
}

pub async fn workspace_diff(session: &str, path: &str) -> Result<WorkspaceDiff, ErrorEnvelope> {
    invoke_value(
        "workspace_diff",
        &serde_json::json!({ "session": session, "path": path }),
    )
    .await
}

pub async fn workspace_history(
    session: &str,
    skip: usize,
    query: &str,
) -> Result<CommitHistory, ErrorEnvelope> {
    invoke_value(
        "workspace_history",
        &serde_json::json!({ "session": session, "skip": skip, "query": query }),
    )
    .await
}

pub async fn workspace_commit(session: &str, hash: &str) -> Result<CommitDetail, ErrorEnvelope> {
    invoke_value(
        "workspace_commit",
        &serde_json::json!({ "session": session, "hash": hash }),
    )
    .await
}

pub async fn compare_models(
    session: &str,
    prompt: &str,
    models: &[String],
) -> Result<Vec<Comparison>, ErrorEnvelope> {
    invoke_value(
        "compare_models",
        &serde_json::json!({ "session": session, "prompt": prompt, "models": models }),
    )
    .await
}

pub async fn session_new(project: Option<&str>) -> Result<SessionView, ErrorEnvelope> {
    invoke_value("session_new", &serde_json::json!({ "project": project })).await
}

pub async fn session_load(id: &str) -> Result<SessionView, ErrorEnvelope> {
    invoke_value("session_load", &serde_json::json!({ "id": id })).await
}

pub async fn session_meter_set(
    session: &str,
    usage: Option<bh_types::ipc::RequestUsage>,
    throughput: Option<StoredThroughput>,
) -> Result<(), ErrorEnvelope> {
    invoke(
        "session_meter_set",
        &serde_json::json!({
            "session": session,
            "usage": usage,
            "throughput": throughput,
        }),
    )
    .await
}

pub async fn session_question_clear(session: &str) -> Result<(), ErrorEnvelope> {
    invoke(
        "session_question_clear",
        &serde_json::json!({ "session": session }),
    )
    .await
}

pub async fn session_list() -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value("session_list", &()).await
}

pub async fn session_deleted_list() -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value("session_deleted_list", &()).await
}

pub async fn session_purge(id: &str) -> Result<bool, ErrorEnvelope> {
    invoke_value("session_purge", &serde_json::json!({"id":id})).await
}

pub async fn session_restore(id: &str) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value("session_restore", &serde_json::json!({ "id": id })).await
}

pub async fn session_delete(id: &str) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value("session_delete", &serde_json::json!({ "id": id })).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

pub async fn todos_list(session: &str) -> Result<Vec<TodoItem>, ErrorEnvelope> {
    invoke_value("todos_list", &serde_json::json!({ "session": session })).await
}

pub async fn todos_set(session: &str, items: &[TodoItem]) -> Result<Vec<TodoItem>, ErrorEnvelope> {
    invoke_value(
        "todos_set",
        &serde_json::json!({ "session": session, "items": items }),
    )
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Exited { code: Option<i32> },
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub id: String,
    pub name: String,
    pub state: TaskState,
    pub bytes: usize,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub started_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedTask {
    pub session: String,
    pub id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    pub state: TaskState,
    #[serde(default)]
    pub tail: String,
}

pub async fn tasks_list(session: &str) -> Result<Vec<TaskView>, ErrorEnvelope> {
    invoke_value("tasks_list", &serde_json::json!({ "session": session })).await
}

pub async fn task_stop(session: &str, id: &str) -> Result<bool, ErrorEnvelope> {
    invoke_value(
        "task_stop",
        &serde_json::json!({ "session": session, "id": id }),
    )
    .await
}
pub async fn session_rename(id: &str, title: &str) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value(
        "session_rename",
        &serde_json::json!({ "id": id, "title": title }),
    )
    .await
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub source: String,
    pub action: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RewindPoint {
    pub index: usize,
    pub prompt: String,
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RewindOutcome {
    pub prompt: String,
    pub restored: usize,
}

pub fn builtin_commands() -> Vec<SlashCommand> {
    bh_types::ipc::SLASH_PROMPTS
        .into_iter()
        .map(|item| (item, false))
        .chain(
            bh_types::ipc::SLASH_ACTIONS
                .into_iter()
                .map(|item| (item, true)),
        )
        .map(|((name, description), action)| SlashCommand {
            name: name.to_owned(),
            description: description.to_owned(),
            source: "built-in".into(),
            action,
        })
        .collect()
}

pub async fn slash_list(session: &str) -> Result<Vec<SlashCommand>, ErrorEnvelope> {
    invoke_value("slash_list", &serde_json::json!({ "session": session })).await
}

pub async fn rewind_list(session: &str) -> Result<Vec<RewindPoint>, ErrorEnvelope> {
    invoke_value("rewind_list", &serde_json::json!({ "session": session })).await
}

pub async fn rewind_apply(
    session: &str,
    index: usize,
    mode: &str,
) -> Result<RewindOutcome, ErrorEnvelope> {
    invoke_value(
        "rewind_apply",
        &serde_json::json!({ "session": session, "index": index, "mode": mode }),
    )
    .await
}

pub async fn session_fork(id: &str, index: Option<usize>) -> Result<SessionView, ErrorEnvelope> {
    invoke_value(
        "session_fork",
        &serde_json::json!({ "id": id, "index": index }),
    )
    .await
}

pub async fn session_export(id: &str, format: &str) -> Result<String, ErrorEnvelope> {
    invoke_value(
        "session_export",
        &serde_json::json!({ "id": id, "format": format }),
    )
    .await
}

pub async fn session_import(text: &str) -> Result<SessionView, ErrorEnvelope> {
    invoke_value("session_import", &serde_json::json!({ "text": text })).await
}

pub async fn session_flag_set(
    id: &str,
    flag: &str,
    on: bool,
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value(
        "session_flag_set",
        &serde_json::json!({ "id": id, "flag": flag, "on": on }),
    )
    .await
}

pub async fn session_labels_set(
    id: &str,
    folder: Option<&str>,
    tags: &[String],
) -> Result<Vec<SessionSummary>, ErrorEnvelope> {
    invoke_value(
        "session_labels_set",
        &serde_json::json!({ "id": id, "folder": folder, "tags": tags }),
    )
    .await
}

pub async fn session_search(query: &str) -> Result<Vec<SearchHit>, ErrorEnvelope> {
    invoke_value("session_search", &serde_json::json!({ "query": query })).await
}

pub async fn activity_report(
    session: Option<&str>,
    offset_minutes: i64,
) -> Result<Activity, ErrorEnvelope> {
    invoke_value(
        "activity_report",
        &serde_json::json!({ "session": session, "offsetMinutes": offset_minutes }),
    )
    .await
}

pub async fn project_files(session: &str, query: &str) -> Result<Vec<String>, ErrorEnvelope> {
    invoke_value(
        "project_files",
        &serde_json::json!({ "session": session, "query": query }),
    )
    .await
}

pub async fn window_title(title: &str) -> Result<(), ErrorEnvelope> {
    invoke(
        "plugin:window|set_title",
        &serde_json::json!({ "label": "main", "value": title }),
    )
    .await
}

pub async fn session_set_project(
    id: &str,
    project: Option<&str>,
) -> Result<SessionView, ErrorEnvelope> {
    invoke_value(
        "session_set_project",
        &serde_json::json!({ "id": id, "project": project }),
    )
    .await
}

pub async fn tool_decide(
    session: &str,
    call_id: &str,
    decision: bh_types::ipc::ToolDecision,
    declined: &[usize],
) -> Result<(), ErrorEnvelope> {
    invoke(
        "tool_decide",
        &serde_json::json!({ "session": session, "callId": call_id, "decision": decision, "declined": declined }),
    )
    .await
}

pub async fn question_answer(
    session: &str,
    call_id: &str,
    answers: Vec<Vec<String>>,
) -> Result<(), ErrorEnvelope> {
    invoke(
        "question_answer",
        &serde_json::json!({ "session": session, "callId": call_id, "answers": answers }),
    )
    .await
}

pub async fn question_dismiss(session: &str, call_id: &str) -> Result<(), ErrorEnvelope> {
    invoke(
        "question_dismiss",
        &serde_json::json!({ "session": session, "callId": call_id }),
    )
    .await
}

async fn invoke(command: &str, args: &impl Serialize) -> Result<(), ErrorEnvelope> {
    if in_browser_only() {
        return Err(needs_desktop(command));
    }
    let payload = match args.serialize(&serde_wasm_bindgen::Serializer::json_compatible()) {
        Ok(payload) if payload.is_object() => payload,
        Ok(_) => js_sys::Object::new().into(),
        Err(error) => return Err(internal_error(&error.to_string())),
    };
    let promise =
        tauri_invoke(command, payload).map_err(|raw| internal_error(&format!("{raw:?}")))?;
    match JsFuture::from(promise).await {
        Ok(_) => Ok(()),
        Err(raw) => Err(failed(command, &raw)),
    }
}

fn failed(command: &str, raw: &JsValue) -> ErrorEnvelope {
    let error = serde_wasm_bindgen::from_value::<ErrorEnvelope>(raw.clone())
        .unwrap_or_else(|_| internal_error(&format!("{raw:?}")));
    report_failure(command, &error);
    error
}

fn report_failure(command: &str, error: &ErrorEnvelope) {
    if command == "log_frontend" || error.code == ErrorCode::Cancelled {
        return;
    }
    let request = error
        .request_id
        .as_ref()
        .map_or_else(String::new, |id| format!(" | request id {id}"));
    let line = format!(
        "the command {command} failed with {} ({}): {}{request} | correlation id {} | How to fix: {}.",
        error.code.as_str(),
        error.code.explanation(),
        error.message,
        error.correlation_id,
        error.code.fix()
    );
    let level = if error.code == ErrorCode::Internal {
        "error"
    } else {
        "warn"
    };
    forward_log(level, &line);
}

pub fn forward_log(level: &str, message: &str) {
    if in_browser_only() {
        return;
    }
    let payload = serde_json::json!({ "level": level, "message": message });
    let Ok(value) = payload.serialize(&serde_wasm_bindgen::Serializer::json_compatible()) else {
        return;
    };
    if let Ok(promise) = tauri_invoke("log_frontend", value) {
        spawn_local(async move {
            let _ = JsFuture::from(promise).await;
        });
    }
}

fn internal_error(detail: &str) -> ErrorEnvelope {
    report_error!("IPC failure: {detail}");
    ErrorEnvelope {
        code: ErrorCode::Internal,
        message: "Barry Harness could not reach its backend. Restart the app.".to_owned(),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "ipc".to_owned(),
    }
}

fn unreadable_reply(detail: &str) -> ErrorEnvelope {
    report_error!("IPC reply could not be read: {detail}");
    ErrorEnvelope {
        code: ErrorCode::Internal,
        message: "Barry could not open this. Try again, or restart the app if it keeps happening."
            .to_owned(),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "ipc".to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct Settings {
    pub version: u32,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub system_prompt: String,
    pub font_scale: f32,
    #[serde(default)]
    pub keep_powershell_collapsed: bool,
    pub theme: String,
    pub permission_mode: String,
    #[serde(default)]
    pub skip_full_access_warning: bool,
    #[serde(default)]
    pub custom_tool_rules: Vec<String>,
    #[serde(default)]
    pub trio: TrioSettings,
    #[serde(default)]
    pub shell: String,
    #[serde(default)]
    pub elevated_shell: bool,
    #[serde(default)]
    pub sandbox: String,
    #[serde(default)]
    pub auto_format: bool,
    #[serde(default = "enabled_by_default")]
    pub secret_scanning: bool,
    #[serde(default)]
    pub audit_log: bool,
    #[serde(default)]
    pub zero_data_retention: bool,
    #[serde(default)]
    pub idle_warming: IdleWarmingSettings,
    #[serde(default)]
    pub egress: EgressSettings,
    #[serde(default)]
    pub automations: Vec<AutomationSettings>,
    #[serde(default)]
    pub automations_background: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default)]
    pub enterprise: EnterpriseSettings,
    #[serde(default)]
    pub plan_mode: bool,
    #[serde(default)]
    pub tool_rules: Vec<String>,
    #[serde(default)]
    pub tool_hook: String,
    #[serde(default = "enabled_by_default")]
    pub auto_memory: bool,
    #[serde(default)]
    pub fallback_models: Vec<String>,
    #[serde(default)]
    pub auto_update: bool,
    #[serde(default = "enabled_by_default")]
    pub auto_check_updates: bool,
    #[serde(default = "enabled_by_default")]
    pub graphify_auto: bool,
    #[serde(default = "enabled_by_default")]
    pub humanizer: bool,
    #[serde(default)]
    pub simple_replies: bool,
    #[serde(default)]
    pub professional_coding: bool,
    #[serde(default)]
    pub web_search: WebSearchSettings,
    #[serde(default)]
    pub notifications: NotificationsSettings,
    #[serde(default)]
    pub cache: CacheSettings,
    #[serde(default)]
    pub budget: BudgetSettings,
    #[serde(default)]
    pub logs: LogSettings,
    #[serde(default)]
    pub compact_tokens: Option<u32>,
    #[serde(default)]
    pub compaction: CompactionSettings,
    #[serde(default)]
    pub dictation: bh_types::ipc::DictationSettings,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub active_project: Option<String>,
    #[serde(default)]
    pub project_rules: std::collections::BTreeMap<String, ProjectRules>,
    #[serde(default)]
    pub saver: SaverSettings,
    #[serde(default)]
    pub phone: PhoneSettings,
    #[serde(default)]
    pub custom_providers: Vec<serde_json::Value>,
    #[serde(default)]
    pub enabled_providers: Vec<String>,
    #[serde(default)]
    pub disabled_providers: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<serde_json::Value>,
    #[serde(default)]
    pub remote: RemoteSettings,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RemoteSettings {
    pub enabled: bool,
    pub bind: String,
    #[serde(default)]
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password_hash: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "localhost".to_owned(),
            host: String::new(),
            port: 4891,
            username: "barry".to_owned(),
            password_hash: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub enabled: bool,
    pub running: bool,
    pub bind: String,
    #[serde(default)]
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password_set: bool,
    pub url: String,
    #[serde(default)]
    pub network_url: Option<String>,
    pub addresses: Vec<String>,
    pub fingerprint: Option<String>,
    pub root_fingerprint: Option<String>,
    pub trusted: Option<bool>,
    pub pairing_id: Option<String>,
    pub session_count: usize,
    pub pairing_ttl_secs: u64,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingLink {
    pub id: String,
    pub token: String,
    pub url: String,
    #[serde(default)]
    pub qr_svg: String,
    pub expires_in_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedPassword {
    pub password: String,
    pub status: RemoteStatus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CompressionProfile {
    Disabled,
    Conservative,
    Balanced,
    #[default]
    Aggressive,
    Maximum,
    Custom,
}

impl CompressionProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Conservative => "conservative",
            Self::Balanced => "balanced",
            Self::Aggressive => "aggressive",
            Self::Maximum => "maximum",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "disabled" => Some(Self::Disabled),
            "conservative" => Some(Self::Conservative),
            "balanced" => Some(Self::Balanced),
            "aggressive" => Some(Self::Aggressive),
            "maximum" => Some(Self::Maximum),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct CompactionSettings {
    pub auto: bool,
    pub buffer_percent: u8,
    pub keep_tokens: u32,
    pub filter_commands: bool,
    pub index_results: bool,
    pub history_tree: bool,
    pub selective_pruning: bool,
    pub batch_pruning: bool,
    pub preview_bytes: u32,
    pub protected_turns: u8,
    pub profile: CompressionProfile,
    pub detect_commands: bool,
    pub native_filters: bool,
    pub generic_fallback: bool,
    pub allow_recovery: bool,
    pub track_savings: bool,
    pub compress_git: bool,
    pub compress_build: bool,
    pub compress_tests: bool,
    pub compress_diagnostics: bool,
    pub compress_packages: bool,
    pub compress_search: bool,
    pub compress_listings: bool,
    pub compress_infra: bool,
    pub compress_logs: bool,
    pub compress_mcp_text: bool,
    pub compress_web_text: bool,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            auto: true,
            buffer_percent: 15,
            keep_tokens: 15_000,
            filter_commands: true,
            index_results: true,
            history_tree: true,
            selective_pruning: true,
            batch_pruning: true,
            preview_bytes: 12288,
            protected_turns: 2,
            profile: CompressionProfile::Aggressive,
            detect_commands: true,
            native_filters: true,
            generic_fallback: true,
            allow_recovery: true,
            track_savings: true,
            compress_git: true,
            compress_build: true,
            compress_tests: true,
            compress_diagnostics: true,
            compress_packages: true,
            compress_search: true,
            compress_listings: true,
            compress_infra: true,
            compress_logs: true,
            compress_mcp_text: true,
            compress_web_text: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebSearchSettings {
    pub provider: String,
    pub endpoint: String,
    pub max_results: u8,
}

impl Default for WebSearchSettings {
    fn default() -> Self {
        Self {
            provider: "duckduckgo".to_owned(),
            endpoint: String::new(),
            max_results: 6,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct NotificationsSettings {
    pub enabled: bool,
    pub on_reply: bool,
    pub on_question: bool,
    pub on_error: bool,
    pub on_approval: bool,
    pub only_when_unfocused: bool,
    pub sound: bool,
    pub preview: bool,
    pub preview_chars: u16,
}

impl Default for NotificationsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            on_reply: true,
            on_question: true,
            on_error: true,
            on_approval: true,
            only_when_unfocused: true,
            sound: true,
            preview: true,
            preview_chars: 120,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LogSettings {
    pub level: String,
    pub max_file_mb: u32,
    pub files_kept: u32,
    pub tool_details: bool,
    pub frontend: bool,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            level: "normal".to_owned(),
            max_file_mb: 5,
            files_kept: 3,
            tool_details: false,
            frontend: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LogEntry {
    pub time: String,
    pub level: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LogInfo {
    pub directory: String,
    pub files: usize,
    pub bytes: u64,
}

pub async fn logs_recent(limit: usize) -> Result<Vec<LogEntry>, ErrorEnvelope> {
    invoke_value("logs_recent", &serde_json::json!({ "limit": limit })).await
}

pub async fn logs_info() -> Result<LogInfo, ErrorEnvelope> {
    invoke_value("logs_info", &()).await
}

pub async fn logs_clear() -> Result<usize, ErrorEnvelope> {
    invoke_value("logs_clear", &()).await
}

pub async fn open_external(url: &str) -> Result<(), ErrorEnvelope> {
    invoke("open_external", &serde_json::json!({ "url": url })).await
}

pub async fn log_open_folder() -> Result<(), ErrorEnvelope> {
    invoke("log_open_folder", &()).await
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct CacheSettings {
    pub extended_retention: bool,
    pub warm_prefix: bool,
    pub stored_continuation: bool,
    pub enabled: bool,
    pub long_ttl: bool,
    pub compatible: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BudgetSettings {
    pub conversation_usd: Option<f64>,
    pub day_usd: Option<f64>,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            long_ttl: true,
            extended_retention: false,
            warm_prefix: false,
            stored_continuation: false,
            compatible: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IdleWarmingSettings {
    pub enabled: bool,
    pub interval_minutes: u32,
}

impl Default for IdleWarmingSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 15,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EgressSettings {
    pub block_private: bool,
    pub allow_hosts: Vec<String>,
}

impl Default for EgressSettings {
    fn default() -> Self {
        Self {
            block_private: true,
            allow_hosts: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutomationSettings {
    pub id: String,
    pub prompt: String,
    pub minutes: u32,
    pub recurring: bool,
    pub paused: bool,
    pub due: u64,
    pub project: Option<String>,
    pub last_sent: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProjectRules {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub permission_mode: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SaverSettings {
    pub model: String,
    pub simple_questions: bool,
    pub near_limit: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PhoneSettings {
    pub enabled: bool,
    pub server: String,
    pub topic: String,
}

impl Default for PhoneSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            server: "https://ntfy.sh".to_owned(),
            topic: String::new(),
        }
    }
}

impl Settings {
    #[must_use]
    pub fn for_project(&self, project: Option<&str>) -> Self {
        let mut settings = self.clone();
        if let Some(rules) = project.and_then(|id| self.project_rules.get(id)) {
            settings.provider.clone_from(&rules.provider);
            settings.model.clone_from(&rules.model);
            settings.effort.clone_from(&rules.effort);
            settings.permission_mode.clone_from(&rules.permission_mode);
        }
        settings
    }

    #[must_use]
    pub fn rules(&self) -> ProjectRules {
        ProjectRules {
            provider: self.provider.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            permission_mode: self.permission_mode.clone(),
        }
    }

    pub fn change_in(&mut self, project: Option<&str>, apply: impl FnOnce(&mut Self)) {
        let Some(id) = project.filter(|id| self.project_rules.contains_key(*id)) else {
            apply(self);
            return;
        };
        let general = self.rules();
        let mut changed = self.for_project(Some(id));
        apply(&mut changed);
        if changed.project_rules.contains_key(id) {
            changed.project_rules.insert(id.to_owned(), changed.rules());
        }
        changed.provider = general.provider;
        changed.model = general.model;
        changed.effort = general.effort;
        changed.permission_mode = general.permission_mode;
        *self = changed;
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
#[allow(clippy::struct_field_names)]
pub struct EnterpriseSettings {
    pub sso_required: bool,
    pub sso_issuer: String,
    pub sso_client_id: String,
    pub sso_scopes: String,
}

impl Default for EnterpriseSettings {
    fn default() -> Self {
        Self {
            sso_required: false,
            sso_issuer: String::new(),
            sso_client_id: String::new(),
            sso_scopes: "openid profile email".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrioSettings {
    pub enabled: bool,
    pub collections: TrioCollections,
    pub automation_level: String,
    pub agents: TrioAgentSettings,
    pub learning_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrioAgentSettings {
    pub enabled: bool,
    pub tool_access: String,
    pub models: std::collections::BTreeMap<String, RoleModel>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RoleModel {
    pub provider: String,
    pub model: String,
}

impl Default for TrioAgentSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            tool_access: "role".to_owned(),
            models: std::collections::BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TrioCollections {
    pub superpowers: bool,
    pub gsd: bool,
    pub ponytail: bool,
}

impl Default for TrioSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            collections: TrioCollections::default(),
            automation_level: "suggest".to_owned(),
            agents: TrioAgentSettings::default(),
            learning_enabled: true,
        }
    }
}

impl Default for TrioCollections {
    fn default() -> Self {
        Self {
            superpowers: true,
            gsd: true,
            ponytail: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    pub id: String,
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub provider: String,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub family: String,
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub free: bool,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output: Option<u32>,
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub vision: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub group: String,
    pub protocol: String,
    pub base_url: String,
    pub enabled: bool,
    #[serde(default)]
    pub key_source: Option<KeySource>,
    pub kind: String,
    #[serde(default)]
    pub notes_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    Stored,
    Environment,
    NotNeeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListState {
    Ok,
    Stale,
    NeedsLogin,
    Error,
    Loading,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    pub provider: String,
    #[serde(default)]
    pub provider_name: String,
    pub state: ListState,
    #[serde(default)]
    pub message: Option<String>,
}

impl ProviderInfo {
    pub fn built_in(&self) -> bool {
        self.kind == "builtin"
    }

    pub fn custom(&self) -> bool {
        self.kind == "custom"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomProviderDraft {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub protocol: String,
    pub auth: String,
    pub auth_header: String,
    pub models_path: String,
    pub model_ids: String,
}

fn enabled_by_default() -> bool {
    true
}

impl Settings {
    pub fn extension_project(&self) -> Option<String> {
        let id = self.active_project.as_deref()?;
        self.projects
            .iter()
            .find(|project| project.id == id || project.path == id)
            .map(|project| project.path.clone())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            provider: "anthropic".to_owned(),
            model: "claude-opus-5-5".to_owned(),
            effort: "high".to_owned(),
            system_prompt: String::new(),
            font_scale: 1.0,
            keep_powershell_collapsed: false,
            theme: "system".to_owned(),
            permission_mode: "ask".to_owned(),
            skip_full_access_warning: false,
            custom_tool_rules: Vec::new(),
            trio: TrioSettings::default(),
            shell: "auto".to_owned(),
            elevated_shell: false,
            sandbox: "off".to_owned(),
            auto_format: false,
            secret_scanning: true,
            audit_log: false,
            zero_data_retention: false,
            idle_warming: IdleWarmingSettings::default(),
            egress: EgressSettings::default(),
            automations: Vec::new(),
            automations_background: false,
            close_to_tray: false,
            enterprise: EnterpriseSettings::default(),
            plan_mode: false,
            tool_rules: Vec::new(),
            tool_hook: String::new(),
            auto_memory: true,
            fallback_models: Vec::new(),
            auto_update: false,
            auto_check_updates: true,
            graphify_auto: true,
            web_search: WebSearchSettings::default(),
            notifications: NotificationsSettings::default(),
            cache: CacheSettings::default(),
            budget: BudgetSettings::default(),
            logs: LogSettings::default(),
            humanizer: true,
            simple_replies: false,
            professional_coding: false,
            compact_tokens: None,
            compaction: CompactionSettings::default(),
            dictation: bh_types::ipc::DictationSettings::default(),
            projects: Vec::new(),
            active_project: None,
            project_rules: std::collections::BTreeMap::new(),
            saver: SaverSettings::default(),
            phone: PhoneSettings::default(),
            custom_providers: Vec::new(),
            enabled_providers: Vec::new(),
            disabled_providers: Vec::new(),
            mcp_servers: Vec::new(),
            remote: RemoteSettings::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInStatus {
    pub provider: String,
    pub signed_in: bool,
    pub account_label: Option<String>,
    pub expires_at: Option<u64>,
    pub has_api_key: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInOutcome {
    pub kind: String,
    pub account_label: Option<String>,
    pub expires_at: Option<u64>,
}

impl SignInOutcome {
    pub fn signed_in(&self) -> bool {
        self.kind == "signedIn"
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeStatus {
    pub installed: bool,
    pub signed_in: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub percent: u8,
    pub resets_at: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderLive {
    pub model: Option<String>,
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ClaudeSignIn {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexStatus {
    pub installed: bool,
    pub signed_in: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct CodexSignIn {
    pub url: String,
    pub code: String,
}

pub async fn settings_get() -> Result<Settings, ErrorEnvelope> {
    invoke_value("settings_get", &()).await
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstructionView {
    pub label: String,
    pub chars: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillView {
    pub name: String,
    pub description: String,
    pub source: String,
    #[serde(default)]
    pub official: bool,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginView {
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub skills: usize,
    pub instructions: usize,
    pub servers: usize,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct ServerView {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub running: bool,
    pub tools: usize,
    pub error: Option<String>,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub oauth: bool,
    #[serde(default)]
    pub oauth_signed_in: bool,
    #[serde(default)]
    pub oauth_expires_at: Option<u64>,
}

impl ServerView {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            self.id.clone()
        } else {
            self.name.clone()
        }
    }

    pub fn state(&self) -> String {
        if self.error.is_some() {
            return "Couldn't connect. Check the service settings.".to_owned();
        }
        if !self.enabled {
            return "Turned off".to_owned();
        }
        if self.running {
            return "Connected".to_owned();
        }
        "Not started yet".to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsView {
    #[serde(default)]
    pub trio_phase: Option<String>,
    pub global: String,
    pub instructions: Vec<InstructionView>,
    pub skills: Vec<SkillView>,
    pub plugins: Vec<PluginView>,
    pub servers: Vec<ServerView>,
}

pub async fn extensions_get(project: Option<&str>) -> Result<ExtensionsView, ErrorEnvelope> {
    invoke_value("extensions_get", &serde_json::json!({ "project": project })).await
}

pub async fn mcp_sync() -> Result<ExtensionsView, ErrorEnvelope> {
    invoke_value("mcp_sync", &()).await
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OAuthStatus {
    pub signed_in: bool,
    pub expires_at: Option<u64>,
}

pub async fn mcp_oauth_sign_in(server_id: &str) -> Result<OAuthStatus, ErrorEnvelope> {
    invoke_value(
        "mcp_oauth_sign_in",
        &serde_json::json!({ "serverId": server_id }),
    )
    .await
}

pub async fn mcp_oauth_sign_out(server_id: &str) -> Result<OAuthStatus, ErrorEnvelope> {
    invoke_value(
        "mcp_oauth_sign_out",
        &serde_json::json!({ "serverId": server_id }),
    )
    .await
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SsoStatus {
    pub signed_in: bool,
    pub expires_at: Option<u64>,
    pub issuer: String,
}

pub async fn sso_status() -> Result<SsoStatus, ErrorEnvelope> {
    invoke_value("sso_status", &()).await
}

pub async fn sso_sign_in() -> Result<SsoStatus, ErrorEnvelope> {
    invoke_value("sso_sign_in", &()).await
}

pub async fn sso_sign_out() -> Result<SsoStatus, ErrorEnvelope> {
    invoke_value("sso_sign_out", &()).await
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomAgentView {
    pub name: String,
    pub description: String,
    pub role: String,
    pub tools: Vec<String>,
    pub model: Option<String>,
}

pub async fn custom_agents_list(
    project: Option<&str>,
) -> Result<Vec<CustomAgentView>, ErrorEnvelope> {
    invoke_value(
        "custom_agents_list",
        &serde_json::json!({ "project": project }),
    )
    .await
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub installed: bool,
    pub installed_skills: Vec<String>,
}

pub async fn catalog_list() -> Result<Vec<CatalogView>, ErrorEnvelope> {
    invoke_value("catalog_list", &()).await
}

pub async fn catalog_install(id: &str) -> Result<CatalogView, ErrorEnvelope> {
    invoke_value("catalog_install", &serde_json::json!({ "id": id })).await
}

pub async fn catalog_remove(id: &str) -> Result<CatalogView, ErrorEnvelope> {
    invoke_value("catalog_remove", &serde_json::json!({ "id": id })).await
}

pub async fn settings_set(
    settings: &Settings,
    base: Option<u64>,
) -> Result<Settings, ErrorEnvelope> {
    let payload = match base {
        Some(base) => serde_json::json!({ "settings": settings, "base": base }),
        None => serde_json::json!({ "settings": settings }),
    };
    invoke_value("settings_set", &payload).await
}

pub async fn settings_revision() -> Result<u64, ErrorEnvelope> {
    invoke_value("settings_revision", &()).await
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LearningView {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub steps: Vec<String>,
    pub task_kind: String,
    pub phase: Option<String>,
    pub evidence: String,
    pub status: String,
}

pub async fn learning_list(project: &str) -> Result<Vec<LearningView>, ErrorEnvelope> {
    invoke_value("learning_list", &serde_json::json!({ "project": project })).await
}

pub async fn learning_decide(
    project: &str,
    id: &str,
    status: &str,
) -> Result<LearningView, ErrorEnvelope> {
    invoke_value(
        "learning_decide",
        &serde_json::json!({ "project": project, "id": id, "status": status }),
    )
    .await
}

pub async fn credential_state() -> Result<Vec<SignInStatus>, ErrorEnvelope> {
    invoke_value("credential_state", &()).await
}

pub async fn credential_set(provider: &str, api_key: &str) -> Result<SignInStatus, ErrorEnvelope> {
    invoke_value(
        "credential_set",
        &serde_json::json!({ "provider": provider, "apiKey": api_key }),
    )
    .await
}

pub async fn credential_delete(provider: &str) -> Result<SignInStatus, ErrorEnvelope> {
    invoke_value(
        "credential_delete",
        &serde_json::json!({ "provider": provider }),
    )
    .await
}

pub async fn sign_in(provider: &str) -> Result<SignInOutcome, ErrorEnvelope> {
    invoke_value("sign_in", &serde_json::json!({ "provider": provider })).await
}

pub async fn claude_live() -> Result<ProviderLive, ErrorEnvelope> {
    invoke_value("claude_live", &()).await
}

pub async fn claude_status() -> Result<ClaudeStatus, ErrorEnvelope> {
    invoke_value("claude_status", &()).await
}

pub async fn claude_sign_in() -> Result<ClaudeSignIn, ErrorEnvelope> {
    invoke_value("claude_sign_in", &()).await
}

pub async fn claude_sign_in_wait() -> Result<ClaudeStatus, ErrorEnvelope> {
    invoke_value("claude_sign_in_wait", &()).await
}

pub async fn claude_sign_in_code(code: &str) -> Result<ClaudeStatus, ErrorEnvelope> {
    invoke_value("claude_sign_in_code", &serde_json::json!({ "code": code })).await
}

pub async fn claude_sign_out() -> Result<ClaudeStatus, ErrorEnvelope> {
    invoke_value("claude_sign_out", &()).await
}

pub async fn claude_install() -> Result<(), ErrorEnvelope> {
    invoke("claude_install", &()).await
}

pub async fn codex_live() -> Result<ProviderLive, ErrorEnvelope> {
    invoke_value("codex_live", &()).await
}

pub async fn codex_cancel_switch() -> Result<(), ErrorEnvelope> {
    invoke("codex_cancel_switch", &()).await
}

pub async fn codex_switch_workspace() -> Result<CodexStatus, ErrorEnvelope> {
    invoke_value("codex_switch_workspace", &()).await
}

pub async fn codex_status() -> Result<CodexStatus, ErrorEnvelope> {
    invoke_value("codex_status", &()).await
}

pub async fn codex_sign_in() -> Result<CodexSignIn, ErrorEnvelope> {
    invoke_value("codex_sign_in", &()).await
}

pub async fn codex_sign_in_wait() -> Result<CodexStatus, ErrorEnvelope> {
    invoke_value("codex_sign_in_wait", &()).await
}

pub async fn codex_sign_out() -> Result<CodexStatus, ErrorEnvelope> {
    invoke_value("codex_sign_out", &()).await
}

pub async fn codex_install() -> Result<(), ErrorEnvelope> {
    invoke("codex_install", &()).await
}

pub async fn sign_out(provider: &str) -> Result<SignInStatus, ErrorEnvelope> {
    invoke_value("sign_out", &serde_json::json!({ "provider": provider })).await
}

async fn invoke_value<T: DeserializeOwned>(
    command: &str,
    args: &impl Serialize,
) -> Result<T, ErrorEnvelope> {
    if in_browser_only() {
        return browser_value(command, args);
    }
    let raw = invoke_raw(command, args).await?;
    serde_wasm_bindgen::from_value(raw).map_err(|error| unreadable_reply(&error.to_string()))
}

pub fn in_browser_only() -> bool {
    let scope = js_sys::global();
    js_sys::Reflect::get(&scope, &JsValue::from_str("__TAURI_INTERNALS__"))
        .map_or(true, |bridge| bridge.is_undefined() || bridge.is_null())
}

fn needs_desktop(_command: &str) -> ErrorEnvelope {
    ErrorEnvelope {
        code: ErrorCode::Internal,
        message: "Open the Barry desktop app to use this feature.".to_owned(),
        retryable: false,
        user_action: None,
        request_id: None,
        correlation_id: "preview".to_owned(),
    }
}

#[cfg_attr(not(feature = "preview"), allow(unused_variables))]
fn browser_value<T: DeserializeOwned>(
    command: &str,
    args: &impl Serialize,
) -> Result<T, ErrorEnvelope> {
    #[cfg(feature = "preview")]
    if let Some(value) = crate::preview::value(command, args) {
        return serde_json::from_value(value).map_err(|error| unreadable_reply(&error.to_string()));
    }
    Err(needs_desktop(command))
}

async fn invoke_raw(command: &str, args: &impl Serialize) -> Result<JsValue, ErrorEnvelope> {
    let payload = match args.serialize(&serde_wasm_bindgen::Serializer::json_compatible()) {
        Ok(payload) if payload.is_object() => payload,
        Ok(_) => js_sys::Object::new().into(),
        Err(error) => return Err(internal_error(&error.to_string())),
    };
    let promise =
        tauri_invoke(command, payload).map_err(|raw| internal_error(&format!("{raw:?}")))?;
    match JsFuture::from(promise).await {
        Ok(value) => Ok(value),
        Err(raw) => Err(failed(command, &raw)),
    }
}

#[derive(Deserialize)]
struct EventEnvelope<T> {
    payload: T,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        #[serde(default)]
        notes: Option<String>,
    },
    Downloading {
        version: String,
        downloaded: u64,
        #[serde(default)]
        total: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UpdateStatus {
    pub current_version: String,
    #[serde(flatten)]
    pub phase: UpdatePhase,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UpdateAvailable {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct UpdateProgress {
    pub downloaded: u64,
    #[serde(default)]
    pub total: Option<u64>,
}

pub async fn update_status() -> Result<UpdateStatus, ErrorEnvelope> {
    invoke_value("update_status", &()).await
}

pub async fn update_check() -> Result<UpdateStatus, ErrorEnvelope> {
    invoke_value("update_check", &()).await
}

pub async fn update_install() -> Result<(), ErrorEnvelope> {
    invoke("update_install", &()).await
}

pub struct Listener {
    _subscription: Subscription,
    event: &'static str,
    registration: Rc<Cell<Option<u32>>>,
    stopped: Rc<Cell<bool>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stopped.set(true);
        if let Some(registration) = self.registration.take() {
            unlisten(self.event, registration);
        }
    }
}

fn unlisten(event: &'static str, registration: u32) {
    let args = serde_json::json!({ "event": event, "eventId": registration });
    spawn_local(async move {
        if let Err(error) = invoke_raw("plugin:event|unlisten", &args).await {
            report_error!(
                "the {event} listener could not be removed: {}",
                error.message
            );
        }
    });
}

fn listen_event(event: &'static str, handler: impl Fn(JsValue) + 'static) -> Option<Listener> {
    if in_browser_only() {
        return None;
    }
    let callback = Closure::<dyn FnMut(JsValue)>::new(handler);
    let Ok(id) = transform_callback(callback.as_ref().unchecked_ref(), false) else {
        report_error!("the {event} listener could not be registered");
        return None;
    };
    let listener = Listener {
        _subscription: Subscription {
            id,
            _callback: callback,
        },
        event,
        registration: Rc::default(),
        stopped: Rc::default(),
    };
    let registration = Rc::clone(&listener.registration);
    let stopped = Rc::clone(&listener.stopped);
    let args = serde_json::json!({
        "event": event,
        "target": { "kind": "Any" },
        "handler": id
    });
    spawn_local(async move {
        let outcome = invoke_raw("plugin:event|listen", &args)
            .await
            .and_then(|raw| {
                serde_wasm_bindgen::from_value::<u32>(raw)
                    .map_err(|error| internal_error(&error.to_string()))
            });
        match outcome {
            Ok(assigned) if stopped.get() => unlisten(event, assigned),
            Ok(assigned) => {
                registration.set(Some(assigned));
                if event == "app-close-requested"
                    && let Err(error) = invoke_raw("close_guard_ready", &()).await
                {
                    report_error!("the close guard could not be enabled: {}", error.message);
                }
            }
            Err(error) => report_error!("the {event} listener was rejected: {}", error.message),
        }
    });
    Some(listener)
}

fn listen_payload<T: DeserializeOwned>(
    event: &'static str,
    handler: impl Fn(T) + 'static,
) -> Option<Listener> {
    listen_event(event, move |raw| {
        match serde_wasm_bindgen::from_value::<EventEnvelope<T>>(raw) {
            Ok(envelope) => handler(envelope.payload),
            Err(error) => report_error!("malformed {event} event: {error}"),
        }
    })
}

pub fn listen_menu(handler: impl Fn(String) + 'static) -> Option<Listener> {
    listen_payload("menu", handler)
}

pub fn listen_update_available(handler: impl Fn(UpdateAvailable) + 'static) -> Option<Listener> {
    listen_payload("update-available", handler)
}

pub fn listen_update_progress(handler: impl Fn(UpdateProgress) + 'static) -> Option<Listener> {
    listen_payload("update-progress", handler)
}

pub fn listen_models_changed(handler: impl Fn() + 'static) -> Option<Listener> {
    listen_event("models-changed", move |_| handler())
}

pub fn listen_close_requested(handler: impl Fn() + 'static) -> Option<Listener> {
    listen_event("app-close-requested", move |_| handler())
}

pub fn listen_extensions_changed(handler: impl Fn() + 'static) -> Option<Listener> {
    listen_event("extensions-changed", move |_| handler())
}

pub fn listen_settings_changed(handler: impl Fn() + 'static) -> Option<Listener> {
    listen_event("settings-changed", move |_| handler())
}

pub fn listen_sessions_changed(handler: impl Fn() + 'static) -> Option<Listener> {
    listen_event("sessions-changed", move |_| handler())
}

pub fn listen_agent_message(
    handler: impl Fn(bh_types::ipc::AgentMessage) + 'static,
) -> Option<Listener> {
    listen_payload("agent-message", handler)
}

pub fn listen_terminal(
    handler: impl Fn((String, bh_types::ipc::UiEvent)) + 'static,
) -> Option<Listener> {
    listen_payload("powershell-event", handler)
}

pub fn listen_tasks_changed(handler: impl Fn(String) + 'static) -> Option<Listener> {
    listen_payload("tasks-changed", handler)
}

pub fn listen_task_finished(handler: impl Fn(FinishedTask) + 'static) -> Option<Listener> {
    listen_payload("task-finished", handler)
}

pub async fn finish_close() -> Result<(), ErrorEnvelope> {
    invoke("finish_close", &()).await
}

pub async fn remote_logout() -> Result<(), ErrorEnvelope> {
    invoke("remote_logout", &()).await
}

pub fn listen_remote_resync(handler: impl Fn() + 'static) -> Option<Listener> {
    listen_event("remote-resync", move |_| handler())
}

pub async fn remote_certificate(
    action: &str,
    fingerprint: &str,
) -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value(
        "remote_certificate",
        &serde_json::json!({"action":action,"fingerprint":fingerprint}),
    )
    .await
}

pub async fn remote_status() -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value("remote_status", &()).await
}

pub async fn remote_set_enabled(enabled: bool) -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value(
        "remote_set_enabled",
        &serde_json::json!({ "enabled": enabled }),
    )
    .await
}

pub async fn remote_set_bind(bind: String, host: String) -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value(
        "remote_set_bind",
        &serde_json::json!({ "bind": bind, "host": host }),
    )
    .await
}

pub async fn remote_set_port(port: u16) -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value("remote_set_port", &serde_json::json!({ "port": port })).await
}

pub async fn remote_set_username(username: String) -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value(
        "remote_set_username",
        &serde_json::json!({ "username": username }),
    )
    .await
}

pub async fn remote_set_password(
    password: Option<&str>,
    generate: bool,
) -> Result<GeneratedPassword, ErrorEnvelope> {
    invoke_value(
        "remote_set_password",
        &serde_json::json!({ "password": password, "generate": generate }),
    )
    .await
}

pub async fn remote_generate_password() -> Result<GeneratedPassword, ErrorEnvelope> {
    invoke_value("remote_generate_password", &()).await
}

pub async fn remote_revoke_sessions() -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value("remote_revoke_sessions", &()).await
}

pub async fn remote_new_pairing(address: Option<String>) -> Result<PairingLink, ErrorEnvelope> {
    invoke_value(
        "remote_new_pairing",
        &serde_json::json!({ "address": address }),
    )
    .await
}

pub async fn remote_clear_pairing() -> Result<RemoteStatus, ErrorEnvelope> {
    invoke_value("remote_clear_pairing", &()).await
}

pub async fn notify(title: &str, body: &str, sound: bool) -> Result<(), ErrorEnvelope> {
    invoke(
        "notify",
        &serde_json::json!({ "title": title, "body": body, "sound": sound }),
    )
    .await
}

pub async fn phone_notify(title: &str, body: &str) -> Result<(), ErrorEnvelope> {
    invoke(
        "phone_notify",
        &serde_json::json!({ "title": title, "body": body }),
    )
    .await
}

pub async fn phone_topic() -> Result<String, ErrorEnvelope> {
    invoke_value("phone_topic", &()).await
}

pub async fn phone_test(server: &str, topic: &str) -> Result<(), ErrorEnvelope> {
    invoke(
        "phone_test",
        &serde_json::json!({ "server": server, "topic": topic }),
    )
    .await
}

pub async fn models_list() -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    invoke_value("models_list", &()).await
}

pub async fn models_refresh(provider: Option<&str>) -> Result<Vec<ModelInfo>, ErrorEnvelope> {
    invoke_value(
        "models_refresh",
        &serde_json::json!({ "provider": provider }),
    )
    .await
}

pub async fn provider_status() -> Result<Vec<ProviderStatus>, ErrorEnvelope> {
    invoke_value("provider_status", &()).await
}

pub async fn providers_list() -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    invoke_value("providers_list", &()).await
}

pub async fn custom_provider_save(
    draft: &CustomProviderDraft,
) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    let listed = !draft.models_path.trim().is_empty();
    let models = if listed {
        serde_json::json!({
            "kind": "live",
            "path": draft.models_path.trim(),
            "list_key": "data",
            "id_key": "id",
            "label_key": "name"
        })
    } else {
        serde_json::json!({ "kind": "static" })
    };
    let auth = match draft.auth.as_str() {
        "header" => serde_json::json!({ "kind": "header", "name": draft.auth_header.trim() }),
        "x_api_key" => serde_json::json!({ "kind": "x_api_key" }),
        "none" => serde_json::json!({ "kind": "none" }),
        _ => serde_json::json!({ "kind": "bearer" }),
    };
    let typed: Vec<String> = if listed {
        Vec::new()
    } else {
        draft
            .model_ids
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let spec = serde_json::json!({
        "id": draft.id.trim(),
        "name": draft.name.trim(),
        "group": "custom",
        "base_url": draft.base_url.trim(),
        "protocol": draft.protocol,
        "auth": auth,
        "extra_headers": [],
        "models": models,
        "static_models": typed,
        "models_dev_key": serde_json::Value::Null,
        "reasoning": { "kind": "none" },
        "reasoning_delta_fields": [],
        "credential_key": draft.id.trim(),
        "env_var": serde_json::Value::Null,
        "send_version": draft.protocol == "anthropic_messages",
        "context_window": serde_json::Value::Null,
        "max_output": serde_json::Value::Null,
        "notes_url": serde_json::Value::Null
    });
    invoke_value("custom_provider_save", &serde_json::json!({ "spec": spec })).await
}

pub async fn custom_provider_delete(id: &str) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    invoke_value("custom_provider_delete", &serde_json::json!({ "id": id })).await
}

pub async fn provider_enable(id: &str, enabled: bool) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    invoke_value(
        "provider_enable",
        &serde_json::json!({ "id": id, "enabled": enabled }),
    )
    .await
}

pub async fn project_pick() -> Result<Option<ProjectEntry>, ErrorEnvelope> {
    invoke_value("project_pick", &()).await
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub path: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub places: Vec<FolderEntry>,
    #[serde(default)]
    pub folders: Vec<FolderEntry>,
}

pub fn remote_mode() -> bool {
    let scope = js_sys::global();
    js_sys::Reflect::get(&scope, &JsValue::from_str("__BH_REMOTE__"))
        .is_ok_and(|flag| flag.is_truthy())
}

pub async fn fs_list(path: Option<&str>) -> Result<FolderListing, ErrorEnvelope> {
    invoke_value("fs_list", &serde_json::json!({ "path": path })).await
}

pub async fn project_add_path(path: &str) -> Result<ProjectEntry, ErrorEnvelope> {
    invoke_value("project_add_path", &serde_json::json!({ "path": path })).await
}

pub async fn project_rename(id: &str, name: &str) -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    invoke_value(
        "project_rename",
        &serde_json::json!({ "id": id, "name": name }),
    )
    .await
}

pub async fn project_remove(id: &str) -> Result<Vec<ProjectEntry>, ErrorEnvelope> {
    invoke_value("project_remove", &serde_json::json!({ "id": id })).await
}

#[cfg(test)]
mod tests {
    use super::{Settings, UpdatePhase, UpdateStatus};

    #[test]
    fn a_change_inside_a_project_stays_in_its_own_rules() {
        let mut settings = Settings {
            model: "big".to_owned(),
            ..Settings::default()
        };
        settings.change_in(Some("a"), |settings| settings.model = "mid".to_owned());
        assert_eq!(settings.model, "mid");
        settings
            .project_rules
            .insert("a".to_owned(), settings.rules());
        settings.change_in(Some("a"), |settings| {
            settings.model = "small".to_owned();
            settings.plan_mode = true;
        });
        assert_eq!(settings.model, "mid");
        assert!(settings.plan_mode);
        assert_eq!(settings.for_project(Some("a")).model, "small");
        assert_eq!(settings.for_project(Some("b")).model, "mid");
        settings.change_in(Some("a"), |settings| settings.project_rules.clear());
        assert_eq!(settings.for_project(Some("a")).model, "mid");
    }

    #[test]
    fn extensions_resolve_project_ids_and_legacy_paths() {
        let mut settings = Settings::default();
        settings.projects.push(super::ProjectEntry {
            id: "project-id".into(),
            name: "Project".into(),
            path: "D:/workspace".into(),
        });
        for selected in ["project-id", "D:/workspace"] {
            settings.active_project = Some(selected.into());
            assert_eq!(
                settings.extension_project().as_deref(),
                Some("D:/workspace")
            );
        }
        settings.active_project = Some("removed".into());
        assert_eq!(settings.extension_project(), None);
    }

    fn status(json: &str) -> UpdateStatus {
        serde_json::from_str(json).expect("the status should parse")
    }

    #[test]
    fn update_status_reads_every_phase() {
        assert_eq!(
            status(r#"{"current_version":"0.3.0","phase":"idle"}"#).phase,
            UpdatePhase::Idle
        );
        assert_eq!(
            status(r#"{"current_version":"0.3.0","phase":"up_to_date"}"#).phase,
            UpdatePhase::UpToDate
        );
        assert_eq!(
            status(
                r#"{"current_version":"0.3.0","phase":"available","version":"0.4.0","notes":null}"#
            )
            .phase,
            UpdatePhase::Available {
                version: "0.4.0".to_owned(),
                notes: None
            }
        );
        let downloading = status(
            r#"{"current_version":"0.3.0","phase":"downloading","version":"0.4.0","downloaded":10,"total":null}"#,
        );
        assert_eq!(downloading.current_version, "0.3.0");
        assert_eq!(
            downloading.phase,
            UpdatePhase::Downloading {
                version: "0.4.0".to_owned(),
                downloaded: 10,
                total: None
            }
        );
    }

    #[test]
    fn settings_without_the_update_check_key_default_to_on() {
        let mut value = serde_json::to_value(Settings::default()).expect("settings serialize");
        value
            .as_object_mut()
            .expect("settings are an object")
            .remove("auto_check_updates");
        let older: Settings = serde_json::from_value(value).expect("older settings load");
        assert!(older.auto_check_updates);
    }
}
