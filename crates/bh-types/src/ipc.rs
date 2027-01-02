use serde::{Deserialize, Serialize};

use crate::{ErrorCode, StopReason, Usage, UserAction};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitSource {
    Provider,
    Configured,
    BuiltIn,
    #[default]
    Assumed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextLimit {
    #[serde(default)]
    pub tokens: Option<u32>,
    #[serde(default)]
    pub source: LimitSource,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheReport {
    pub prefix: String,
    pub reused: u64,
    pub total: u64,
    pub writes: u64,
    pub refresh_input: u64,
    pub requests: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTotals {
    pub usage: Usage,
    pub requests: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    #[serde(default)]
    pub cost_micros: u64,
    #[serde(default)]
    pub priced: u64,
    #[serde(default)]
    pub reported: u64,
    #[serde(default)]
    pub covered: u64,
    #[serde(default)]
    pub turn_micros: Option<u64>,
}

impl SessionTotals {
    pub fn add(&mut self, usage: Usage) {
        let total = &mut self.usage;
        for (sum, value) in [
            (&mut total.input_tokens, usage.input_tokens),
            (&mut total.output_tokens, usage.output_tokens),
            (&mut total.cache_read_tokens, usage.cache_read_tokens),
            (
                &mut total.cache_write_5m_tokens,
                usage.cache_write_5m_tokens,
            ),
            (
                &mut total.cache_write_1h_tokens,
                usage.cache_write_1h_tokens,
            ),
            (&mut total.reasoning_tokens, usage.reasoning_tokens),
        ] {
            *sum = sum.saturating_add(value);
        }
        self.requests = self.requests.saturating_add(1);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ReceivedRequestUsage")]
pub struct RequestUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<SessionTotals>,
    pub usage: Option<Usage>,
    pub context: Option<ContextLimit>,
}

#[derive(Deserialize)]
struct ReceivedRequestUsage {
    #[serde(default)]
    cache: Option<CacheReport>,
    #[serde(default)]
    totals: Option<SessionTotals>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    context: Option<ContextLimit>,
    #[serde(default)]
    context_window: Option<u32>,
}

impl From<ReceivedRequestUsage> for RequestUsage {
    fn from(received: ReceivedRequestUsage) -> Self {
        let legacy = received.context_window.map(|tokens| ContextLimit {
            tokens: Some(tokens),
            source: LimitSource::BuiltIn,
        });
        Self {
            usage: received.usage,
            cache: received.cache,
            totals: received.totals,
            context: received.context.or(legacy),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub id: String,
    pub from_session: String,
    pub from_run: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_role: Option<String>,
    pub to: String,
    #[serde(default = "default_message_kind")]
    pub kind: String,
    pub text: String,
    pub created_at: i64,
}

fn default_message_kind() -> String {
    "note".to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactOutcome {
    pub compacted: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_before: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_after: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub user_action: Option<UserAction>,
    pub request_id: Option<String>,
    pub correlation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionPrompt {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiple: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamFrame {
    Batch {
        events: Vec<UiEvent>,
    },
    Closed {
        reason: CloseReason,
    },
    Approval {
        call_id: String,
        name: String,
        preview: ToolPreview,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parts: Vec<String>,
    },
    Question {
        call_id: String,
        questions: Vec<QuestionPrompt>,
    },
    MessageRead {
        text: String,
    },
    Usage(RequestUsage),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPreview {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaPlayback>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::ImageBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPlayback {
    pub kind: String,
    pub title: String,
    pub src: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDecision {
    Allow,
    AllowSession,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Attachment {
    Path {
        path: String,
    },
    Inline {
        name: String,
        media_type: String,
        data: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    DesktopRequest {
        session: String,
        project: Option<String>,
        request_id: String,
        operation: String,
        arguments: String,
    },
    Compacting {
        active: bool,
    },
    Thinking,
    PreparingTool {
        name: String,
    },
    ModelSwitched {
        model: String,
        reason: String,
    },
    Subagent {
        run_id: String,
        parent_call_id: String,
        role: String,
        frame: Box<StreamFrame>,
    },
    SubagentStarted {
        run_id: String,
        parent_call_id: String,
        role: String,
        provider: String,
        model: String,
        task: String,
    },
    TextDelta {
        index: u32,
        text: String,
    },
    ReasoningDelta {
        index: u32,
        text: String,
    },
    BlockDone {
        index: u32,
        block: CompletedBlock,
    },
    ToolCall {
        index: u32,
        call_id: String,
        name: String,
        preview: ToolPreview,
    },
    ToolResult {
        call_id: String,
        name: String,
        ok: bool,
        preview: ToolPreview,
    },
    PowerShellStarted {
        call_id: String,
        command: String,
    },
    ToolOutput {
        call_id: String,
        stream: ToolStream,
        text: String,
    },
    ToolExit {
        call_id: String,
        code: Option<i32>,
        duration_ms: u64,
        truncated: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompletedBlock {
    Text {
        text: String,
    },
    Reasoning {
        summary: String,
    },
    ToolUse {
        call_id: String,
        name: String,
        input: String,
    },
    ToolResult {
        call_id: String,
        name: String,
        ok: bool,
        preview: ToolPreview,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CloseReason {
    Completed { stop_reason: StopReason },
    Cancelled,
    Failed { error: ErrorEnvelope },
}

pub const DICTATION_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "Detect automatically"),
    ("af", "Afrikaans"),
    ("sq", "Albanian"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("hy", "Armenian"),
    ("as", "Assamese"),
    ("az", "Azerbaijani"),
    ("ba", "Bashkir"),
    ("eu", "Basque"),
    ("be", "Belarusian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("br", "Breton"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("zh", "Chinese"),
    ("hr", "Croatian"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("nl", "Dutch"),
    ("en", "English"),
    ("et", "Estonian"),
    ("fo", "Faroese"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("gl", "Galician"),
    ("ka", "Georgian"),
    ("de", "German"),
    ("el", "Greek"),
    ("gu", "Gujarati"),
    ("ht", "Haitian Creole"),
    ("ha", "Hausa"),
    ("haw", "Hawaiian"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("is", "Icelandic"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("jw", "Javanese"),
    ("kn", "Kannada"),
    ("kk", "Kazakh"),
    ("km", "Khmer"),
    ("ko", "Korean"),
    ("lo", "Lao"),
    ("la", "Latin"),
    ("lv", "Latvian"),
    ("ln", "Lingala"),
    ("lt", "Lithuanian"),
    ("lb", "Luxembourgish"),
    ("mk", "Macedonian"),
    ("mg", "Malagasy"),
    ("ms", "Malay"),
    ("ml", "Malayalam"),
    ("mt", "Maltese"),
    ("mi", "Maori"),
    ("mr", "Marathi"),
    ("mn", "Mongolian"),
    ("my", "Myanmar"),
    ("ne", "Nepali"),
    ("no", "Norwegian"),
    ("nn", "Nynorsk"),
    ("oc", "Occitan"),
    ("ps", "Pashto"),
    ("fa", "Persian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("pa", "Punjabi"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sa", "Sanskrit"),
    ("sr", "Serbian"),
    ("sn", "Shona"),
    ("sd", "Sindhi"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("so", "Somali"),
    ("es", "Spanish"),
    ("su", "Sundanese"),
    ("sw", "Swahili"),
    ("sv", "Swedish"),
    ("tl", "Tagalog"),
    ("tg", "Tajik"),
    ("ta", "Tamil"),
    ("tt", "Tatar"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("bo", "Tibetan"),
    ("tr", "Turkish"),
    ("tk", "Turkmen"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("vi", "Vietnamese"),
    ("cy", "Welsh"),
    ("yi", "Yiddish"),
    ("yo", "Yoruba"),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DictationSettings {
    pub microphone: String,
    pub language: String,
    pub seconds: u64,
    pub threads: u8,
    pub beam: u8,
    pub punctuation: bool,
    pub remove_fillers: bool,
    pub vocabulary: String,
}

impl Default for DictationSettings {
    fn default() -> Self {
        Self {
            microphone: String::new(),
            language: "auto".into(),
            seconds: 120,
            threads: 0,
            beam: 5,
            punctuation: true,
            remove_fillers: true,
            vocabulary: String::new(),
        }
    }
}
impl DictationSettings {
    pub fn normalize(&mut self) {
        if !DICTATION_LANGUAGES
            .iter()
            .any(|(code, _)| *code == self.language)
        {
            self.language = "auto".into();
        }
        self.seconds = self.seconds.clamp(5, 120);
        self.threads = self.threads.min(8);
        self.beam = self.beam.clamp(1, 8);
        self.vocabulary = self
            .vocabulary
            .chars()
            .filter(|c| !c.is_control())
            .take(400)
            .collect();
    }
}

pub const SLASH_ACTIONS: [(&str, &str); 16] = [
    (
        "rewind",
        "Go back to an earlier message and undo its file changes",
    ),
    ("new", "Start a new conversation"),
    ("compact", "Summarize the conversation to free up context"),
    ("settings", "Open settings"),
    (
        "fork",
        "Branch here, or add a task to run the copy in the background",
    ),
    ("export", "Save this conversation as a Markdown file"),
    ("import", "Open a conversation that was exported as JSON"),
    ("copy", "Copy this conversation as Markdown"),
    ("find", "Find words in this conversation"),
    ("pin", "Pin this conversation to the top, or unpin it"),
    ("archive", "Archive this conversation, or take it back out"),
    ("prompts", "Open your saved prompts"),
    ("stats", "Show messages, working time, tools and tokens"),
    ("focus", "Hide everything except the conversation"),
    ("shortcuts", "Show the keyboard shortcuts"),
    ("compare", "Ask two models the same thing side by side"),
];

pub const SLASH_PROMPTS: [(&str, &str); 11] = [
    (
        "goal",
        "Work toward a verified goal. Use clear to stop or resume to retry",
    ),
    (
        "batch",
        "Plan independent tasks, then use approve to run them in separate checkouts",
    ),
    ("context", "Inspect estimated context usage and capacity"),
    (
        "architect",
        "Plan with the architect model and apply with the implementer",
    ),
    (
        "watch",
        "Watch a project file for new AI! comments, or use off",
    ),
    (
        "btw",
        "Ask a side question without changing the conversation",
    ),
    ("voice", "Start or stop local microphone dictation"),
    ("share", "Write a summary of this conversation to share"),
    (
        "autocompact",
        "Set the automatic summary threshold, such as 100k or auto",
    ),
    ("review", "Review uncommitted changes, a commit or a branch"),
    (
        "init",
        "Create or update the AGENTS.md instructions for this project",
    ),
];

#[cfg(test)]
mod tests {
    use super::{ContextLimit, LimitSource, RequestUsage, StreamFrame, ToolDecision, ToolPreview};

    #[test]
    fn the_wire_names_are_stable() {
        assert_eq!(
            serde_json::to_string(&ToolDecision::AllowSession).unwrap(),
            "\"allow_session\""
        );
        let frame = StreamFrame::Approval {
            call_id: "c1".to_owned(),
            name: "write_file".to_owned(),
            preview: ToolPreview::default(),
            parts: Vec::new(),
        };
        let json = serde_json::to_string(&frame).unwrap();
        assert!(json.contains("\"type\":\"approval\""));
        assert!(json.contains("\"call_id\":\"c1\""));
    }

    #[test]
    fn a_usage_frame_names_the_limit_and_where_it_came_from() {
        let frame = StreamFrame::Usage(RequestUsage {
            totals: None,
            cache: None,
            usage: None,
            context: Some(ContextLimit {
                tokens: Some(1_000_000),
                source: LimitSource::Provider,
            }),
        });
        let json = serde_json::to_string(&frame).unwrap();
        assert!(json.contains("\"context\":{\"tokens\":1000000,\"source\":\"provider\"}"));
        assert_eq!(serde_json::from_str::<StreamFrame>(&json).unwrap(), frame);
    }

    #[test]
    fn an_older_usage_payload_keeps_its_context_window() {
        let legacy: RequestUsage =
            serde_json::from_str(r#"{"usage":null,"context_window":200000}"#).unwrap();
        assert_eq!(
            legacy.context,
            Some(ContextLimit {
                tokens: Some(200_000),
                source: LimitSource::BuiltIn,
            })
        );
        let empty: RequestUsage = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, RequestUsage::default());
    }

    #[test]
    fn an_unknown_limit_is_assumed_and_has_no_tokens() {
        assert_eq!(
            ContextLimit::default(),
            ContextLimit {
                tokens: None,
                source: LimitSource::Assumed,
            }
        );
    }
}
