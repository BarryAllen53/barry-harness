use serde_json::{Value, json};

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const MODERN_VERSION: &str = "2026-07-28";
pub const MAX_TOOLS: usize = 500;
pub const MAX_PAGES: usize = 20;
pub const MAX_OUTPUT_CHARS: usize = 100_000;
pub const MAX_DESCRIPTION_CHARS: usize = 2_000;

pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": {
            "name": "barry-harness",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

pub fn initialized() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

pub fn cancelled(request_id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {
            "requestId": request_id,
            "reason": "the operator stopped the turn"
        }
    })
}

pub fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/clientInfo": {
            "name": "barry-harness",
            "version": env!("CARGO_PKG_VERSION")
        },
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/protocolVersion": MODERN_VERSION
    })
}

pub fn with_meta(mut params: Value) -> Value {
    if !params.is_object() {
        params = json!({});
    }
    if let Some(object) = params.as_object_mut() {
        object.insert("_meta".to_owned(), modern_meta());
    }
    params
}

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

pub fn parse_tools(result: &Value) -> (Vec<ToolDef>, Option<String>) {
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?.trim().to_owned();
                    if name.is_empty() {
                        return None;
                    }
                    let description = item
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .chars()
                        .take(MAX_DESCRIPTION_CHARS)
                        .collect();
                    let schema = item
                        .get("inputSchema")
                        .filter(|schema| schema.is_object())
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                    Some(ToolDef {
                        name,
                        description,
                        schema,
                    })
                })
                .collect()
        });
    let next = result
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned);
    (tools, next)
}

pub fn render_call(result: &Value) -> (String, bool) {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut text = String::new();
    if let Some(blocks) = result.get("content").and_then(Value::as_array) {
        for block in blocks {
            let piece = match block.get("type").and_then(Value::as_str) {
                Some("text") => block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                Some("image") => "[image omitted]".to_owned(),
                Some("audio") => "[audio omitted]".to_owned(),
                Some("resource") => resource_label(block),
                Some(other) => format!("[{other} block]"),
                None => String::new(),
            };
            if piece.is_empty() {
                continue;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&piece);
            if text.chars().count() >= MAX_OUTPUT_CHARS {
                break;
            }
        }
    }
    if text.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        text = structured.to_string();
    }
    if text.chars().count() > MAX_OUTPUT_CHARS {
        text = text.chars().take(MAX_OUTPUT_CHARS).collect::<String>();
        text.push_str("\n[the output was longer and was cut]");
    }
    if text.is_empty() {
        text.push_str("(the server returned no content)");
    }
    (text, is_error)
}

fn resource_label(block: &Value) -> String {
    let uri = block
        .pointer("/resource/uri")
        .and_then(Value::as_str)
        .or_else(|| block.get("uri").and_then(Value::as_str))
        .unwrap_or_default();
    format!("[resource: {uri}]")
}

pub fn error_of(response: &Value) -> Option<(i64, String, Option<Value>)> {
    let error = response.get("error")?;
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("the server refused the request")
        .to_owned();
    Some((code, message, error.get("data").cloned()))
}

pub fn is_unsupported_version(code: i64, message: &str, data: Option<&Value>) -> bool {
    let mentions = message.to_ascii_lowercase().contains("protocol version")
        || message.to_ascii_lowercase().contains("unsupported")
        || data.is_some_and(|data| {
            data.get("supportedVersions").is_some()
                || data
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("protocol version")
        });
    mentions && matches!(code, -32600 | -32602 | -32000 | -32001 | -32022)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        MAX_OUTPUT_CHARS, error_of, is_unsupported_version, parse_tools, render_call, with_meta,
    };

    #[test]
    fn a_tools_page_keeps_the_cursor() {
        let (tools, next) = parse_tools(&json!({
            "tools": [
                {"name": "a", "description": "does a", "inputSchema": {"type": "object"}},
                {"name": "", "description": "nameless"},
                {"description": "no name"}
            ],
            "nextCursor": "page-2"
        }));
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "a");
        assert_eq!(next.as_deref(), Some("page-2"));
    }

    #[test]
    fn a_tool_without_a_schema_gets_an_object_schema() {
        let (tools, next) = parse_tools(&json!({"tools": [{"name": "a"}]}));
        assert_eq!(tools[0].schema, json!({"type": "object", "properties": {}}));
        assert!(next.is_none());
    }

    #[test]
    fn text_blocks_are_joined_and_the_error_flag_is_kept() {
        let (text, is_error) = render_call(&json!({
            "content": [{"type": "text", "text": "one"}, {"type": "text", "text": "two"}],
            "isError": true
        }));
        assert_eq!(text, "one\ntwo");
        assert!(is_error);
    }

    #[test]
    fn an_image_block_names_the_omission() {
        let (text, is_error) = render_call(&json!({
            "content": [{"type": "image", "mimeType": "image/png", "data": "AA=="}]
        }));
        assert_eq!(text, "[image omitted]");
        assert!(!is_error);
    }

    #[test]
    fn a_long_output_is_cut() {
        let long = "x".repeat(MAX_OUTPUT_CHARS + 10);
        let (text, _) = render_call(&json!({"content": [{"type": "text", "text": long}]}));
        assert!(text.chars().count() <= MAX_OUTPUT_CHARS + 60);
        assert!(text.ends_with("cut]"));
    }

    #[test]
    fn an_error_response_is_read() {
        let (code, message, data) = error_of(&json!({
            "error": {"code": -32601, "message": "no such method", "data": {"a": 1}}
        }))
        .unwrap();
        assert_eq!(code, -32601);
        assert_eq!(message, "no such method");
        assert!(data.is_some());
    }

    #[test]
    fn an_unsupported_version_error_is_recognized() {
        assert!(is_unsupported_version(
            -32000,
            "Unsupported protocol version",
            None
        ));
        assert!(!is_unsupported_version(-32601, "no such method", None));
    }

    #[test]
    fn the_modern_meta_names_the_protocol_version() {
        let params = with_meta(json!({"cursor": "x"}));
        assert_eq!(params["cursor"], "x");
        assert_eq!(
            params["_meta"]["io.modelcontextprotocol/protocolVersion"],
            super::MODERN_VERSION
        );
    }
}
