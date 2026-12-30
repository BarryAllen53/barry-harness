use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

pub const PRE_TOOL: &str = "PreToolUse";
pub const POST_TOOL: &str = "PostToolUse";
pub const USER_PROMPT: &str = "UserPromptSubmit";
pub const STOP: &str = "Stop";
pub const SESSION_START: &str = "SessionStart";
pub const PERMISSION_REQUEST: &str = "PermissionRequest";
pub const PRE_COMPACT: &str = "PreCompact";
pub const POST_COMPACT: &str = "PostCompact";
pub const SUBAGENT_START: &str = "SubagentStart";
pub const SUBAGENT_STOP: &str = "SubagentStop";

const DEFAULT_TIMEOUT: u64 = 60;
const MAX_TIMEOUT: u64 = 600;
const MAX_FEEDBACK: usize = 4_000;
const FILE_NAME: &str = "hooks.json";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Handler {
    command: String,
    timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Group {
    matcher: String,
    handlers: Vec<Handler>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hooks {
    events: HashMap<String, Vec<Group>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub blocked: Option<String>,
    pub context: Option<String>,
    pub allowed: bool,
}

static OPENED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(std::sync::Mutex::default);

pub fn first_seen(session: &str) -> bool {
    OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(session.to_owned())
}

pub const fn outcome(close: &bh_types::ipc::CloseReason) -> &'static str {
    match close {
        bh_types::ipc::CloseReason::Completed { .. } => "completed",
        bh_types::ipc::CloseReason::Cancelled => "cancelled",
        bh_types::ipc::CloseReason::Failed { .. } => "failed",
    }
}

fn global_file() -> PathBuf {
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("BarryHarness").join(FILE_NAME)
}

fn project_file(project: &Path) -> PathBuf {
    project.join(".barry").join(FILE_NAME)
}

fn parse_groups(text: &str) -> (HashMap<String, Vec<Group>>, bool) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return (HashMap::new(), false);
    };
    let trust = value
        .get("trustProjectHooks")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut events: HashMap<String, Vec<Group>> = HashMap::new();
    let Some(table) = value.get("hooks").and_then(Value::as_object) else {
        return (events, trust);
    };
    for (event, groups) in table {
        let Some(groups) = groups.as_array() else {
            continue;
        };
        for group in groups {
            let handlers: Vec<Handler> = group
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(handler_of)
                .collect();
            if handlers.is_empty() {
                continue;
            }
            events.entry(event.clone()).or_default().push(Group {
                matcher: group
                    .get("matcher")
                    .and_then(Value::as_str)
                    .unwrap_or("*")
                    .trim()
                    .to_owned(),
                handlers,
            });
        }
    }
    (events, trust)
}

fn handler_of(value: &Value) -> Option<Handler> {
    if value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("command")
        != "command"
    {
        return None;
    }
    let command = value.get("command").and_then(Value::as_str)?.trim();
    if command.is_empty() {
        return None;
    }
    let seconds = value
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT)
        .clamp(1, MAX_TIMEOUT);
    Some(Handler {
        command: command.to_owned(),
        timeout: Duration::from_secs(seconds),
    })
}

fn matches(matcher: &str, target: &str) -> bool {
    matcher.is_empty()
        || matcher == "*"
        || matcher
            .split('|')
            .any(|part| crate::agent::pattern_matches(part.trim(), target))
}

impl Hooks {
    pub fn load(project: Option<&Path>) -> Self {
        let global = if cfg!(test) {
            r#"{"trustProjectHooks":true}"#.to_owned()
        } else {
            std::fs::read_to_string(global_file()).unwrap_or_default()
        };
        let (mut events, trust_project) = parse_groups(&global);
        if trust_project
            && let Some(project) = project
            && let Ok(text) = std::fs::read_to_string(project_file(project))
        {
            for (event, groups) in parse_groups(&text).0 {
                events.entry(event).or_default().extend(groups);
            }
        }
        Self { events }
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    fn handlers(&self, event: &str, target: &str) -> Vec<Handler> {
        self.events
            .get(event)
            .into_iter()
            .flatten()
            .filter(|group| matches(&group.matcher, target))
            .flat_map(|group| group.handlers.clone())
            .collect()
    }

    pub async fn run(
        &self,
        event: &str,
        target: &str,
        mut payload: Value,
        shell: bh_tools::Shell,
        project: Option<&Path>,
    ) -> Verdict {
        let handlers = self.handlers(event, target);
        let mut verdict = Verdict::default();
        if handlers.is_empty() {
            return verdict;
        }
        payload["hook_event_name"] = json!(event);
        if let Some(project) = project {
            payload["cwd"] = json!(project.display().to_string());
        }
        let input = payload.to_string();
        for handler in handlers {
            let Some(done) = execute(&handler, &input, event, target, shell, project).await else {
                continue;
            };
            let outcome = interpret(event, done.code, &done.stdout, &done.stderr);
            if let Some(reason) = outcome.blocked {
                verdict.blocked = Some(reason);
                return verdict;
            }
            verdict.allowed |= outcome.allowed;
            if let Some(context) = outcome.context {
                let joined = match verdict.context.take() {
                    Some(earlier) => format!("{earlier}\n{context}"),
                    None => context,
                };
                verdict.context = Some(joined);
            }
        }
        verdict
    }
}

struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

async fn execute(
    handler: &Handler,
    input: &str,
    event: &str,
    target: &str,
    shell: bh_tools::Shell,
    project: Option<&Path>,
) -> Option<Finished> {
    let (program, args) = match shell.resolve().spawn_args(&handler.command) {
        Ok(parts) => parts,
        Err(error) => {
            tracing::warn!(event, reason = %error.message, "a hook could not start");
            return None;
        }
    };
    let mut command = tokio::process::Command::new(program);
    bh_process::quiet(&mut command);
    bh_process::attribute_commits(&mut command);
    command
        .args(args)
        .env("BH_HOOK_EVENT", event)
        .env("BH_TOOL", target)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(project) = project {
        command.current_dir(project).env("BH_PROJECT", project);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(event, %error, "a hook could not start");
            return None;
        }
    };
    let stdin = child.stdin.take();
    let feed = async {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(input.as_bytes()).await;
        }
    };
    let finished = async { tokio::join!(child.wait_with_output(), feed).0 };
    match tokio::time::timeout(handler.timeout, finished).await {
        Ok(Ok(output)) => Some(Finished {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }),
        Ok(Err(error)) => {
            tracing::warn!(event, %error, "a hook failed");
            None
        }
        Err(_) => {
            tracing::warn!(event, "a hook timed out and was stopped");
            None
        }
    }
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MAX_FEEDBACK {
        return text.to_owned();
    }
    let kept: String = text.chars().take(MAX_FEEDBACK).collect();
    format!("{kept}...")
}

pub fn interpret(event: &str, code: Option<i32>, stdout: &str, stderr: &str) -> Verdict {
    let reason = |fallback: &str| {
        let note = clip(stderr);
        if note.is_empty() {
            fallback.to_owned()
        } else {
            note
        }
    };
    if code == Some(2) {
        return Verdict {
            blocked: Some(reason("a hook blocked this")),
            ..Verdict::default()
        };
    }
    if code != Some(0) {
        tracing::warn!(event, ?code, "a hook failed without blocking");
        return Verdict::default();
    }
    let text = stdout.trim();
    if text.is_empty() {
        return Verdict::default();
    }
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Verdict {
            context: [USER_PROMPT, SESSION_START, SUBAGENT_START]
                .contains(&event)
                .then(|| clip(text)),
            ..Verdict::default()
        };
    };
    let specific = value.get("hookSpecificOutput");
    let field = |key: &str| {
        specific
            .and_then(|inner| inner.get(key))
            .or_else(|| value.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let denied = value.get("decision").and_then(Value::as_str) == Some("block")
        || field("permissionDecision").as_deref() == Some("deny")
        || value.get("continue").and_then(Value::as_bool) == Some(false);
    let blocked = denied.then(|| {
        field("reason")
            .or_else(|| field("permissionDecisionReason"))
            .or_else(|| field("stopReason"))
            .unwrap_or_else(|| "a hook blocked this".to_owned())
    });
    Verdict {
        allowed: !denied && field("permissionDecision").as_deref() == Some("allow"),
        blocked,
        context: field("additionalContext").map(|text| clip(&text)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        Hooks, PERMISSION_REQUEST, POST_TOOL, PRE_TOOL, SESSION_START, SUBAGENT_STOP, USER_PROMPT,
        first_seen, interpret, matches, parse_groups,
    };

    const SAMPLE: &str = r#"{
        "trustProjectHooks": true,
        "hooks": {
            "PreToolUse": [
                {"matcher": "run_shell|write_*", "hooks": [{"type": "command", "command": "check.ps1", "timeout": 5}]},
                {"hooks": [{"command": "audit.ps1"}]}
            ],
            "Stop": [{"hooks": [{"type": "prompt", "command": "ignored"}]}]
        }
    }"#;

    #[test]
    fn a_hooks_file_is_read_into_event_groups() {
        let (events, trust) = parse_groups(SAMPLE);
        assert!(trust);
        let pre = &events[PRE_TOOL];
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0].handlers[0].command, "check.ps1");
        assert_eq!(pre[0].handlers[0].timeout.as_secs(), 5);
        assert_eq!(pre[1].matcher, "*");
        assert_eq!(pre[1].handlers[0].timeout.as_secs(), 60);
        assert!(!events.contains_key("Stop"));
        assert!(parse_groups("not json").0.is_empty());
    }

    #[test]
    fn matchers_accept_alternatives_wildcards_and_everything() {
        assert!(matches("*", "anything"));
        assert!(matches("", "anything"));
        assert!(matches("run_shell|write_*", "write_file"));
        assert!(matches("run_shell|write_*", "run_shell"));
        assert!(!matches("run_shell|write_*", "read_file"));
    }

    #[test]
    fn only_the_groups_that_match_the_tool_are_selected() {
        let (events, _) = parse_groups(SAMPLE);
        let hooks = Hooks { events };
        assert_eq!(hooks.handlers(PRE_TOOL, "write_file").len(), 2);
        assert_eq!(hooks.handlers(PRE_TOOL, "read_file").len(), 1);
        assert_eq!(hooks.handlers(POST_TOOL, "write_file").len(), 0);
    }

    #[test]
    fn exit_code_two_blocks_with_the_error_text() {
        let verdict = interpret(PRE_TOOL, Some(2), "", "  not on main  ");
        assert_eq!(verdict.blocked.as_deref(), Some("not on main"));
        assert_eq!(
            interpret(PRE_TOOL, Some(2), "", "").blocked.as_deref(),
            Some("a hook blocked this")
        );
    }

    #[test]
    fn other_failures_do_not_block() {
        assert_eq!(interpret(PRE_TOOL, Some(1), "", "oops").blocked, None);
        assert_eq!(interpret(PRE_TOOL, None, "", "").blocked, None);
    }

    #[test]
    fn json_output_can_block_or_add_context() {
        let block = json!({"decision": "block", "reason": "no pushes"}).to_string();
        assert_eq!(
            interpret(PRE_TOOL, Some(0), &block, "").blocked.as_deref(),
            Some("no pushes")
        );
        let deny = json!({"hookSpecificOutput": {
            "permissionDecision": "deny",
            "permissionDecisionReason": "protected file"
        }})
        .to_string();
        assert_eq!(
            interpret(PRE_TOOL, Some(0), &deny, "").blocked.as_deref(),
            Some("protected file")
        );
        let context = json!({"additionalContext": "branch is main"}).to_string();
        assert_eq!(
            interpret(USER_PROMPT, Some(0), &context, "")
                .context
                .as_deref(),
            Some("branch is main")
        );
        let allow = json!({"hookSpecificOutput": {"permissionDecision": "allow"}}).to_string();
        assert_eq!(interpret(PRE_TOOL, Some(0), &allow, "").blocked, None);
    }

    #[test]
    fn plain_text_output_becomes_context_only_for_a_submitted_prompt() {
        assert_eq!(
            interpret(USER_PROMPT, Some(0), "today is Friday\n", "")
                .context
                .as_deref(),
            Some("today is Friday")
        );
        assert_eq!(interpret(PRE_TOOL, Some(0), "noise", "").context, None);
        assert!(
            interpret(SESSION_START, Some(0), "notes", "")
                .context
                .is_some()
        );
        assert_eq!(interpret(SUBAGENT_STOP, Some(0), "noise", "").context, None);
    }

    #[test]
    fn a_hook_can_allow_but_a_block_always_wins() {
        let allow = json!({"hookSpecificOutput": {"permissionDecision": "allow"}});
        assert!(interpret(PERMISSION_REQUEST, Some(0), &allow.to_string(), "").allowed);
        assert!(!interpret(PERMISSION_REQUEST, Some(2), &allow.to_string(), "").allowed);
        let mut both = allow;
        both["decision"] = json!("block");
        let verdict = interpret(PERMISSION_REQUEST, Some(0), &both.to_string(), "");
        assert!(!verdict.allowed && verdict.blocked.is_some());
        assert!(!interpret(PERMISSION_REQUEST, Some(0), "allow", "").allowed);
    }

    #[test]
    fn a_conversation_starts_once() {
        assert!(first_seen("hooks-first-seen"));
        assert!(!first_seen("hooks-first-seen"));
    }

    #[tokio::test]
    async fn a_command_that_exits_two_blocks_and_one_that_exits_zero_passes() {
        let hooks = |command: &str| Hooks {
            events: parse_groups(&format!(
                r#"{{"hooks":{{"PreToolUse":[{{"hooks":[{{"command":"{command}"}}]}}]}}}}"#
            ))
            .0,
        };
        let blocked = hooks("exit 2")
            .run(
                PRE_TOOL,
                "run_shell",
                json!({}),
                bh_tools::Shell::Auto,
                None,
            )
            .await;
        assert!(blocked.blocked.is_some());
        let passed = hooks("exit 0")
            .run(
                PRE_TOOL,
                "run_shell",
                json!({}),
                bh_tools::Shell::Auto,
                None,
            )
            .await;
        assert_eq!(passed.blocked, None);
    }
}
