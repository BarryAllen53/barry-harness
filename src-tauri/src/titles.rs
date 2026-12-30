use std::{sync::Arc, time::Duration};

use bh_config::Settings;
use bh_provider::{CachePlan, Provider, ProviderRequest, ReasoningConfig, ReasoningDisplay};
use bh_store::{Store, StoredMessage, TitleSource};
use bh_types::{
    ContentBlock, Effort, Message, Role, Stability, SystemPrompt, SystemSegment, TextBlock,
    ipc::{CloseReason, StreamFrame},
};
use tauri::{AppHandle, Emitter, Manager};
use tokio_util::sync::CancellationToken;

use crate::{commands::AppState, providers, turn};

pub const SESSIONS_CHANGED: &str = "sessions-changed";

const TITLE_MAX: usize = 60;
const EXCERPT_MAX: usize = 2_000;
const MAX_OUTPUT_TOKENS: u32 = 512;
const TIMEOUT: Duration = Duration::from_secs(20);
const CORRELATION: &str = "title";

const SYSTEM: &str = "You name conversations. Read the first exchange and reply with a title of at most six words that says what the conversation is about. Write the title in the language the user wrote in. Reply with the title only: no quotes, no markdown, no ending punctuation, no explanation.";

pub fn first_exchange(store: &Store, session: &str) -> bool {
    let unasked = !store.has_user_message(session);
    unasked
        && store
            .title_source(session)
            .is_ok_and(|source| source == Some(TitleSource::Auto))
}

pub fn exchange(messages: &[StoredMessage]) -> Option<(String, String)> {
    let user = messages.iter().find(|message| message.role == "user")?;
    let assistant = messages
        .iter()
        .find(|message| message.role == "assistant" && !message.text.trim().is_empty())?;
    Some((clip(&user.text), clip(&assistant.text)))
}

fn clip(text: &str) -> String {
    text.trim()
        .chars()
        .take(EXCERPT_MAX)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_leading_decor(c: char) -> bool {
    c.is_whitespace() || matches!(c, '#' | '*' | '-' | '"' | '\'' | '`')
}

fn is_trailing_decor(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '`' | '*' | '#' | '.' | ',' | ';' | ':' | '!' | '?'
        )
}

pub fn clean(reply: &str) -> Option<String> {
    let line = reply
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))?;
    let line = line.trim_start_matches(is_leading_decor);
    let line = without_label(line);
    let line = line
        .trim_start_matches(is_leading_decor)
        .trim_end_matches(is_trailing_decor);
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = fit(&collapsed, TITLE_MAX);
    (!title.is_empty()).then_some(title)
}

fn without_label(line: &str) -> &str {
    let Some((label, rest)) = line.split_once(':') else {
        return line;
    };
    let known = matches!(
        label.trim().to_lowercase().as_str(),
        "title" | "conversation title" | "name" | "ad" | "isim" | "başlık" | "baslik"
    );
    if known { rest.trim_start() } else { line }
}

fn fit(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let cut: String = text.chars().take(limit).collect();
    let cut = cut.trim_end();
    match cut.rsplit_once(' ') {
        Some((head, _)) if !head.trim().is_empty() => head.trim_end().to_owned(),
        _ => cut.to_owned(),
    }
}

fn system() -> SystemPrompt {
    SystemPrompt {
        segments: vec![SystemSegment {
            text: SYSTEM.to_owned(),
            stability: Stability::Static,
        }],
    }
}

fn request(
    settings: &Settings,
    exchange: &(String, String),
    limit: u32,
    supported: &[Effort],
) -> ProviderRequest {
    let text = format!(
        "<user>\n{}\n</user>\n\n<assistant>\n{}\n</assistant>",
        exchange.0, exchange.1
    );
    ProviderRequest {
        model: settings.model.clone(),
        system: system(),
        messages: vec![Message {
            role: Role::User,
            blocks: vec![ContentBlock::Text(TextBlock { text })],
            origin: None,
        }],
        tools: Vec::new(),
        max_output_tokens: MAX_OUTPUT_TOKENS.min(limit),
        reasoning: ReasoningConfig {
            effort: Effort::None.clamp_to(supported),
            display: ReasoningDisplay::Omitted,
        },
        cache: CachePlan::default(),
    }
}

pub(crate) fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub async fn suggest(
    provider: &dyn Provider,
    settings: &Settings,
    exchange: &(String, String),
    supported: &[Effort],
    sink: &impl turn::FrameSink,
) -> Option<String> {
    let limit = provider.capabilities(&settings.model).max_output_tokens;
    let request = request(settings, exchange, limit, supported);
    let run = turn::drive(
        provider,
        request,
        CancellationToken::new(),
        CORRELATION,
        sink,
        async || -> Option<Arc<dyn Provider>> { None },
    )
    .await;
    let text = text_of(&run.blocks);
    let title = matches!(run.close, CloseReason::Completed { .. })
        .then(|| clean(&text))
        .flatten();
    if title.is_none() {
        tracing::info!(
            completed = matches!(run.close, CloseReason::Completed { .. }),
            stop_reason = ?run.close,
            text_received = !text.trim().is_empty(),
            "the title request produced no title"
        );
    }
    title
}

pub fn should_name(first: bool, close: &CloseReason) -> bool {
    first && matches!(close, CloseReason::Completed { .. })
}

pub async fn apply(
    store: &Store,
    provider: &dyn Provider,
    settings: &Settings,
    session: &str,
    supported: &[Effort],
    limit: Duration,
    price: Option<bh_types::Price>,
) -> bool {
    let Ok(messages) = store.messages(session) else {
        return false;
    };
    let Some(exchange) = exchange(&messages) else {
        return false;
    };
    let sink = Counting {
        store,
        session,
        price,
    };
    let reply = tokio::time::timeout(
        limit,
        suggest(provider, settings, &exchange, supported, &sink),
    )
    .await;
    if let Err(error) = store.save_usage() {
        tracing::warn!(%error, "the token totals of this conversation were not saved");
    }
    let Some(title) = reply.ok().flatten() else {
        tracing::info!(session, "no title was suggested for the conversation");
        return false;
    };
    match store.auto_title(session, &title) {
        Ok(true) => {
            tracing::info!(session, title = %title, "the conversation was named after its first exchange");
            true
        }
        Ok(false) => {
            tracing::info!(session, "the conversation kept the title it had");
            false
        }
        Err(error) => {
            tracing::warn!(%error, "the suggested title could not be saved");
            false
        }
    }
}

pub async fn name(
    app: &AppHandle,
    settings: &Settings,
    session: &str,
    first: bool,
    close: &CloseReason,
) {
    if !should_name(first, close) {
        return;
    }
    let state = app.state::<AppState>();
    let Some(store) = state.history().cloned() else {
        return;
    };
    let resolved = match providers::resolve(&state, settings, session).await {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::warn!(session, message = %error.message, "a conversation title could not be requested");
            return;
        }
    };
    let supported = state.catalog().supported_efforts(
        &settings.provider,
        &settings.model,
        &resolved.provider.capabilities(&settings.model).efforts,
    );
    if apply(
        &store,
        resolved.provider.as_ref(),
        settings,
        session,
        &supported,
        TIMEOUT,
        resolved.price(state.catalog(), settings),
    )
    .await
        && let Err(error) = app.emit(SESSIONS_CHANGED, session)
    {
        tracing::warn!(%error, "the session list could not be told about the new title");
    }
}

struct Counting<'a> {
    store: &'a Store,
    session: &'a str,
    price: Option<bh_types::Price>,
}

impl turn::FrameSink for Counting<'_> {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        if let StreamFrame::Usage(request) = frame
            && let Some(usage) = request.usage
        {
            let cost = bh_types::request_cost(self.price, usage, crate::automations::now_secs());
            self.store.add_usage(self.session, usage, cost);
        }
        Ok(())
    }
}

#[cfg(test)]
struct Silent;

#[cfg(test)]
impl turn::FrameSink for Silent {
    fn send(&self, _frame: StreamFrame) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bh_provider::{
        CacheCapabilities, CacheMode, Provider, ProviderCapabilities, ProviderError, ProviderEvent,
        ProviderRequest, ProviderStream,
    };
    use bh_store::Store;
    use bh_types::{Effort, ProviderKind, StopReason, Usage};
    use futures_util::{StreamExt, future::BoxFuture};
    use tokio_util::sync::CancellationToken;

    use super::{apply, clean, exchange, first_exchange, should_name, suggest};

    fn scratch() -> crate::test_dir::TestDir {
        crate::test_dir::TestDir::new("bh-titles-test")
    }

    #[test]
    fn a_plain_answer_becomes_the_title() {
        assert_eq!(clean("Fix the parser").as_deref(), Some("Fix the parser"));
    }

    #[test]
    fn quotes_markdown_and_a_label_are_dropped() {
        assert_eq!(
            clean("**Title:** \"Fix the parser.\"").as_deref(),
            Some("Fix the parser")
        );
        assert_eq!(
            clean("Başlık: OAuth oturumunu düzelt").as_deref(),
            Some("OAuth oturumunu düzelt")
        );
    }

    #[test]
    fn only_the_first_usable_line_is_kept() {
        assert_eq!(
            clean("\n\n  ## Release notes  \nBecause the stream went wrong.").as_deref(),
            Some("Release notes")
        );
    }

    #[test]
    fn extra_spaces_collapse_and_a_long_title_stops_at_a_word() {
        assert_eq!(
            clean("  Fix   the   parser  ").as_deref(),
            Some("Fix the parser")
        );
        let long = clean(&"word ".repeat(40)).unwrap();
        assert!(long.chars().count() <= 60);
        assert!(long.ends_with("word"));
        assert!(!long.contains("  "));
    }

    #[test]
    fn an_empty_answer_names_nothing() {
        assert_eq!(clean(""), None);
        assert_eq!(clean("   \n\t\n"), None);
        assert_eq!(clean("\"\"."), None);
    }

    #[test]
    fn only_a_first_exchange_that_is_still_automatic_is_named() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "New session", None).unwrap();
        assert!(first_exchange(&store, "s-1"));
        store
            .append_message("s-1", "Fix the parser", "user", "fix it", None)
            .unwrap();
        assert!(!first_exchange(&store, "s-1"));
        store.create_session("s-2", "New session", None).unwrap();
        store.rename_session("s-2", "My own name").unwrap();
        assert!(!first_exchange(&store, "s-2"));
        assert!(!first_exchange(&store, "s-missing"));
    }

    #[test]
    fn the_exchange_pairs_the_first_question_with_the_first_answer() {
        let path = scratch();
        let store = Store::open(&path).unwrap();
        store.create_session("s-1", "", None).unwrap();
        assert_eq!(exchange(&store.messages("s-1").unwrap()), None);
        store
            .append_message("s-1", "Q", "user", "Why does the stream fail?", None)
            .unwrap();
        store
            .append_message("s-1", "Q", "assistant", "", None)
            .unwrap();
        store
            .append_message(
                "s-1",
                "Q",
                "assistant",
                "The decoder drops the last chunk.",
                None,
            )
            .unwrap();
        let (question, answer) = exchange(&store.messages("s-1").unwrap()).unwrap();
        assert_eq!(question, "Why does the stream fail?");
        assert_eq!(answer, "The decoder drops the last chunk.");
    }

    enum Reply {
        Text(String),
        Fail,
    }

    struct Naming {
        reply: Reply,
        requests: Mutex<Vec<ProviderRequest>>,
    }

    impl Naming {
        fn new(reply: Reply) -> Self {
            Self {
                reply,
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl Provider for Naming {
        fn kind(&self) -> ProviderKind {
            ProviderKind::Anthropic
        }

        fn capabilities(&self, _model: &str) -> ProviderCapabilities {
            ProviderCapabilities {
                context_window: Some(200_000),
                max_output_tokens: 8_192,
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
            self.requests.lock().unwrap().push(request);
            let events = match &self.reply {
                Reply::Text(text) => vec![
                    Ok(ProviderEvent::TextDelta {
                        index: 0,
                        text: text.clone(),
                    }),
                    Ok(ProviderEvent::MessageStop {
                        stop_reason: StopReason::EndTurn,
                        raw_stop: None,
                        usage: Usage::default(),
                    }),
                ],
                Reply::Fail => vec![Err(ProviderError::TruncatedStream)],
            };
            Box::pin(async move { Ok(futures_util::stream::iter(events).boxed()) })
        }
    }

    #[tokio::test]
    async fn the_naming_request_is_small_and_its_reply_becomes_the_title() {
        let provider = Naming::new(Reply::Text("\"OAuth oturumunu düzelt.\"".to_owned()));
        let settings = bh_config::Settings::default();
        let exchange = (
            "Giriş yapınca yönlendirme çalışmıyor".to_owned(),
            "Yönlendirme adresini düzeltiyorum.".to_owned(),
        );
        let title = suggest(
            &provider,
            &settings,
            &exchange,
            &[Effort::None],
            &super::Silent,
        )
        .await
        .unwrap();
        assert_eq!(title, "OAuth oturumunu düzelt");
        let requests = provider.requests.lock().unwrap();
        let request = &requests[0];
        assert!(request.tools.is_empty());
        assert!(request.max_output_tokens <= 512);
        let text = match &request.messages[0].blocks[0] {
            bh_types::ContentBlock::Text(text) => &text.text,
            other => panic!("expected a text block, got {other:?}"),
        };
        assert!(text.contains(&exchange.0));
        assert!(text.contains(&exchange.1));
    }

    #[tokio::test]
    async fn a_reply_without_a_title_is_no_title() {
        let provider = Naming::new(Reply::Text("   ".to_owned()));
        let settings = bh_config::Settings::default();
        let exchange = ("Why?".to_owned(), "Because.".to_owned());
        assert_eq!(
            suggest(
                &provider,
                &settings,
                &exchange,
                &[Effort::None],
                &super::Silent
            )
            .await,
            None
        );
    }

    #[tokio::test]
    async fn a_stream_that_fails_is_no_title() {
        let provider = Naming::new(Reply::Fail);
        let settings = bh_config::Settings::default();
        let exchange = ("Why?".to_owned(), "Because.".to_owned());
        assert_eq!(
            suggest(
                &provider,
                &settings,
                &exchange,
                &[Effort::None],
                &super::Silent
            )
            .await,
            None
        );
    }

    #[test]
    fn only_a_completed_first_exchange_is_named() {
        use bh_types::ipc::CloseReason;
        let completed = CloseReason::Completed {
            stop_reason: StopReason::EndTurn,
        };
        assert!(should_name(true, &completed));
        assert!(!should_name(false, &completed));
        assert!(!should_name(true, &CloseReason::Cancelled));
        let failed = CloseReason::Failed {
            error: crate::errors::invalid_request("x", "t"),
        };
        assert!(!should_name(true, &failed));
    }

    fn seeded(path: &std::path::Path) -> Store {
        let store = Store::open(path).unwrap();
        store.create_session("s-1", "New session", None).unwrap();
        store
            .append_message("s-1", "Fix", "user", "Fix the parser", None)
            .unwrap();
        store
            .append_message("s-1", "Fix", "assistant", "Done.", None)
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_suggested_title_is_saved_and_a_chosen_one_is_not_replaced() {
        let settings = bh_config::Settings::default();
        let limit = std::time::Duration::from_secs(5);
        let path = scratch();
        let store = seeded(&path);
        let provider = Naming::new(Reply::Text("Parser crash".to_owned()));
        assert!(
            apply(
                &store,
                &provider,
                &settings,
                "s-1",
                &[Effort::None],
                limit,
                None
            )
            .await
        );
        assert_eq!(store.view("s-1").unwrap().unwrap().title, "Parser crash");
        let path = scratch();
        let store = seeded(&path);
        store.rename_session("s-1", "Mine").unwrap();
        assert!(
            !apply(
                &store,
                &provider,
                &settings,
                "s-1",
                &[Effort::None],
                limit,
                None
            )
            .await
        );
        assert_eq!(store.view("s-1").unwrap().unwrap().title, "Mine");
    }

    #[tokio::test]
    async fn a_failed_naming_leaves_the_title_untouched() {
        let settings = bh_config::Settings::default();
        let path = scratch();
        let store = seeded(&path);
        let before = store.view("s-1").unwrap().unwrap().title;
        let provider = Naming::new(Reply::Fail);
        let limit = std::time::Duration::from_secs(5);
        assert!(
            !apply(
                &store,
                &provider,
                &settings,
                "s-1",
                &[Effort::None],
                limit,
                None
            )
            .await
        );
        assert_eq!(store.view("s-1").unwrap().unwrap().title, before);
    }

    #[test]
    fn a_title_cut_at_the_limit_never_splits_a_character() {
        let title = clean(&"ğ".repeat(80)).unwrap();
        assert_eq!(title.chars().count(), 60);
    }

    #[tokio::test]
    async fn a_provider_without_an_off_level_is_asked_with_its_lowest_level() {
        let provider = Naming::new(Reply::Text("Parser crash".to_owned()));
        let settings = bh_config::Settings::default();
        let exchange = ("Why?".to_owned(), "Because.".to_owned());
        let supported = [Effort::Low, Effort::Medium, Effort::High];
        suggest(&provider, &settings, &exchange, &supported, &super::Silent).await;
        suggest(
            &provider,
            &settings,
            &exchange,
            &[Effort::None, Effort::Low],
            &super::Silent,
        )
        .await;
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests[0].reasoning.effort, Effort::Low);
        assert_eq!(requests[1].reasoning.effort, Effort::None);
    }

    #[test]
    fn a_code_fence_line_is_skipped() {
        assert_eq!(
            clean(
                "```
Fix the parser
```"
            )
            .as_deref(),
            Some("Fix the parser")
        );
        assert_eq!(
            clean(
                "```
```"
            ),
            None
        );
    }
}
