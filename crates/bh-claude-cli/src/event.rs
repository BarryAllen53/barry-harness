use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct CliEvent {
    pub parent: Option<String>,
    pub kind: CliEventKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CliUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CliEventKind {
    Started {
        session_id: String,
        model: String,
    },
    TextDelta {
        index: u32,
        text: String,
    },
    ThinkingDelta {
        index: u32,
        text: String,
    },
    Text {
        index: u32,
        text: String,
    },
    Thinking {
        index: u32,
        text: String,
    },
    ToolUse {
        call_id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        call_id: String,
        ok: bool,
        content: String,
    },
    Permission {
        request_id: String,
        call_id: String,
        tool: String,
        input: Value,
    },
    Finished {
        ok: bool,
        text: String,
        stop_reason: Option<String>,
        usage: CliUsage,
        cost_usd: f64,
        model: Option<String>,
        context_window: Option<u64>,
    },
    RateLimit {
        five_hour: Option<LimitWindow>,
        seven_day: Option<LimitWindow>,
    },
    Closed,
}

/// How much of a Claude plan window is used (0.0 to 1.0) and when it resets (Unix seconds).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimitWindow {
    pub utilization: f64,
    pub resets_at: i64,
}

fn limit_window(value: Option<&Value>) -> Option<LimitWindow> {
    let value = value?;
    Some(LimitWindow {
        utilization: value.get("utilization").and_then(Value::as_f64)?,
        resets_at: value.get("resetsAt").and_then(Value::as_i64)?,
    })
}

fn rate_limit(object: &Value) -> Vec<CliEvent> {
    let Some(info) = object.get("rate_limit_info") else {
        return Vec::new();
    };
    let windows = info.get("unifiedWindows");
    let named = |name: &str| {
        limit_window(windows.and_then(|windows| windows.get(name))).or_else(|| {
            (info.get("rateLimitType").and_then(Value::as_str) == Some(name))
                .then(|| limit_window(Some(info)))
                .flatten()
        })
    };
    let (five_hour, seven_day) = (named("five_hour"), named("seven_day"));
    if five_hour.is_none() && seven_day.is_none() {
        return Vec::new();
    }
    vec![CliEvent {
        parent: None,
        kind: CliEventKind::RateLimit {
            five_hour,
            seven_day,
        },
    }]
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn unsigned(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn index_of(event: &Value) -> u32 {
    event
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| u32::try_from(index).ok())
        .unwrap_or(0)
}

fn stream_event(parent: Option<&str>, event: &Value) -> Vec<CliEvent> {
    let delta = event.get("delta");
    let kind = match event.get("type").and_then(Value::as_str) {
        Some("content_block_delta") => {
            let index = index_of(event);
            match delta
                .and_then(|delta| delta.get("type"))
                .and_then(Value::as_str)
            {
                Some("text_delta") => delta
                    .and_then(|delta| delta.get("text"))
                    .and_then(Value::as_str)
                    .map(|text| CliEventKind::TextDelta {
                        index,
                        text: text.to_owned(),
                    }),
                Some("thinking_delta") => delta
                    .and_then(|delta| delta.get("thinking"))
                    .and_then(Value::as_str)
                    .map(|text| CliEventKind::ThinkingDelta {
                        index,
                        text: text.to_owned(),
                    }),
                _ => None,
            }
        }
        _ => None,
    };
    kind.map(|kind| CliEvent {
        parent: parent.map(str::to_owned),
        kind,
    })
    .into_iter()
    .collect()
}

fn assistant(parent: Option<&str>, message: &Value) -> Vec<CliEvent> {
    let Some(blocks) = message.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    blocks
        .iter()
        .enumerate()
        .filter_map(|(position, block)| {
            let index = u32::try_from(position).unwrap_or(0);
            let kind = match block.get("type").and_then(Value::as_str)? {
                "text" => CliEventKind::Text {
                    index,
                    text: block.get("text").and_then(Value::as_str)?.to_owned(),
                },
                "thinking" => CliEventKind::Thinking {
                    index,
                    text: block
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                },
                "tool_use" => CliEventKind::ToolUse {
                    call_id: block.get("id").and_then(Value::as_str)?.to_owned(),
                    name: block.get("name").and_then(Value::as_str)?.to_owned(),
                    input: block.get("input").cloned().unwrap_or(Value::Null),
                },
                _ => return None,
            };
            Some(CliEvent {
                parent: parent.map(str::to_owned),
                kind,
            })
        })
        .collect()
}

fn tool_results(parent: Option<&str>, message: &Value) -> Vec<CliEvent> {
    let Some(blocks) = message.get("content").and_then(Value::as_array) else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        .filter_map(|block| {
            Some(CliEvent {
                parent: parent.map(str::to_owned),
                kind: CliEventKind::ToolResult {
                    call_id: block.get("tool_use_id").and_then(Value::as_str)?.to_owned(),
                    ok: !block
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    content: block.get("content").map_or_else(String::new, text_of),
                },
            })
        })
        .collect()
}

fn permission(request_id: &str, request: &Value) -> Vec<CliEvent> {
    if request.get("subtype").and_then(Value::as_str) != Some("can_use_tool") {
        return Vec::new();
    }
    let field = |name: &str| {
        request
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    vec![CliEvent {
        parent: None,
        kind: CliEventKind::Permission {
            request_id: request_id.to_owned(),
            call_id: field("tool_use_id"),
            tool: field("tool_name"),
            input: request.get("input").cloned().unwrap_or(Value::Null),
        },
    }]
}

fn finished(object: &Value) -> Vec<CliEvent> {
    let usage = object.get("usage").unwrap_or(&Value::Null);
    let used = object
        .get("modelUsage")
        .and_then(Value::as_object)
        .and_then(|models| models.iter().next());
    let ok = object.get("subtype").and_then(Value::as_str) == Some("success")
        && !object
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    vec![CliEvent {
        parent: None,
        kind: CliEventKind::Finished {
            ok,
            text: object
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            stop_reason: object
                .get("stop_reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
            usage: CliUsage {
                input_tokens: unsigned(usage, "input_tokens"),
                output_tokens: unsigned(usage, "output_tokens"),
                cache_read_tokens: unsigned(usage, "cache_read_input_tokens"),
                cache_write_tokens: unsigned(usage, "cache_creation_input_tokens"),
            },
            cost_usd: object
                .get("total_cost_usd")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            model: used.map(|(name, _)| name.clone()),
            context_window: used
                .and_then(|(_, usage)| usage.get("contextWindow"))
                .and_then(Value::as_u64),
        },
    }]
}

pub fn parse_line(line: &str) -> Vec<CliEvent> {
    let Ok(object) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let parent = object.get("parent_tool_use_id").and_then(Value::as_str);
    match object.get("type").and_then(Value::as_str) {
        Some("system") if object.get("subtype").and_then(Value::as_str) == Some("init") => {
            let field = |name: &str| {
                object
                    .get(name)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            vec![CliEvent {
                parent: None,
                kind: CliEventKind::Started {
                    session_id: field("session_id"),
                    model: field("model"),
                },
            }]
        }
        Some("stream_event") => object
            .get("event")
            .map_or_else(Vec::new, |event| stream_event(parent, event)),
        Some("assistant") => object
            .get("message")
            .map_or_else(Vec::new, |message| assistant(parent, message)),
        Some("user") => object
            .get("message")
            .map_or_else(Vec::new, |message| tool_results(parent, message)),
        Some("control_request") => permission(
            object
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            object.get("request").unwrap_or(&Value::Null),
        ),
        Some("result") => finished(&object),
        Some("rate_limit_event") => rate_limit(&object),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{CliEventKind, CliUsage, parse_line};

    fn one(line: &str) -> CliEventKind {
        let mut events = parse_line(line);
        assert_eq!(events.len(), 1, "{line}");
        events.remove(0).kind
    }

    #[test]
    fn a_text_and_a_thinking_delta_keep_their_block_index() {
        let text = json!({"type":"stream_event","event":{"type":"content_block_delta","index":2,"delta":{"type":"text_delta","text":"hi"}}});
        let thinking = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}}});
        assert_eq!(
            one(&text.to_string()),
            CliEventKind::TextDelta {
                index: 2,
                text: "hi".to_owned()
            }
        );
        assert_eq!(
            one(&thinking.to_string()),
            CliEventKind::ThinkingDelta {
                index: 0,
                text: "hm".to_owned()
            }
        );
    }

    #[test]
    fn an_assistant_message_yields_each_block_and_its_subagent_parent() {
        let line = json!({"type":"assistant","parent_tool_use_id":"toolu_parent","message":{"content":[
            {"type":"thinking","thinking":""},
            {"type":"text","text":"done"},
            {"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"echo hi"}}
        ]}});
        let events = parse_line(&line.to_string());
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|event| event.parent.as_deref() == Some("toolu_parent"))
        );
        assert_eq!(
            events[2].kind,
            CliEventKind::ToolUse {
                call_id: "toolu_1".to_owned(),
                name: "Bash".to_owned(),
                input: json!({"command":"echo hi"})
            }
        );
    }

    #[test]
    fn a_tool_result_reads_text_and_the_error_flag() {
        let plain = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"out","is_error":false}]}});
        let listed = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","is_error":true,"content":[{"type":"text","text":"no"},{"type":"text","text":"way"}]}]}});
        assert_eq!(
            one(&plain.to_string()),
            CliEventKind::ToolResult {
                call_id: "a".to_owned(),
                ok: true,
                content: "out".to_owned()
            }
        );
        assert_eq!(
            one(&listed.to_string()),
            CliEventKind::ToolResult {
                call_id: "b".to_owned(),
                ok: false,
                content: "no\nway".to_owned()
            }
        );
    }

    #[test]
    fn a_permission_request_carries_the_tool_and_its_input() {
        let line = json!({"type":"control_request","request_id":"r9","request":{"subtype":"can_use_tool","tool_name":"Write","tool_use_id":"toolu_7","input":{"file_path":"a.txt"}}});
        assert_eq!(
            one(&line.to_string()),
            CliEventKind::Permission {
                request_id: "r9".to_owned(),
                call_id: "toolu_7".to_owned(),
                tool: "Write".to_owned(),
                input: json!({"file_path":"a.txt"})
            }
        );
        let other = json!({"type":"control_request","request_id":"r1","request":{"subtype":"hook_callback"}});
        assert_eq!(parse_line(&other.to_string()), Vec::new());
    }

    #[test]
    fn a_result_reports_success_usage_and_cost() {
        let line = json!({"type":"result","subtype":"success","is_error":false,"result":"ok","stop_reason":"end_turn","total_cost_usd":0.5,"usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":5,"cache_creation_input_tokens":6}});
        assert_eq!(
            one(&line.to_string()),
            CliEventKind::Finished {
                ok: true,
                text: "ok".to_owned(),
                stop_reason: Some("end_turn".to_owned()),
                usage: CliUsage {
                    input_tokens: 3,
                    output_tokens: 4,
                    cache_read_tokens: 5,
                    cache_write_tokens: 6
                },
                cost_usd: 0.5,
                model: None,
                context_window: None
            }
        );
        let modelled = json!({"type":"result","subtype":"success","modelUsage":{"claude-sonnet-5-5":{"contextWindow":1_000_000}}});
        assert!(matches!(
            one(&modelled.to_string()),
            CliEventKind::Finished { model: Some(model), context_window: Some(1_000_000), .. }
                if model == "claude-sonnet-5-5"
        ));
        let failed = json!({"type":"result","subtype":"error_during_execution","is_error":true});
        assert!(matches!(
            one(&failed.to_string()),
            CliEventKind::Finished { ok: false, .. }
        ));
    }

    #[test]
    fn the_init_message_names_the_session_and_model() {
        let line =
            json!({"type":"system","subtype":"init","session_id":"s1","model":"claude-sonnet-5-5"});
        assert_eq!(
            one(&line.to_string()),
            CliEventKind::Started {
                session_id: "s1".to_owned(),
                model: "claude-sonnet-5-5".to_owned()
            }
        );
        assert_eq!(parse_line("not json"), Vec::new());
        assert_eq!(parse_line(r#"{"type":"rate_limit_event"}"#), Vec::new());
    }

    #[test]
    fn a_rate_limit_event_reports_both_plan_windows() {
        let line = json!({"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.91,"resetsAt":100,"unifiedWindows":{"five_hour":{"utilization":0.91,"resetsAt":100},"seven_day":{"utilization":0.2,"resetsAt":900}}}});
        let CliEventKind::RateLimit {
            five_hour,
            seven_day,
        } = one(&line.to_string())
        else {
            panic!("not a rate limit event");
        };
        assert_eq!(five_hour.unwrap().resets_at, 100);
        assert!((seven_day.unwrap().utilization - 0.2).abs() < 1e-9);
    }
}
