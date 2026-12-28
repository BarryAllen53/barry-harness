use serde_json::{Value, json};

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const MODERN_VERSION: &str = "2026-07-28";
pub const MAX_TOOLS: usize = 500;
pub const MAX_PAGES: usize = 20;
pub const MAX_OUTPUT_CHARS: usize = 100_000;
pub const MAX_DESCRIPTION_CHARS: usize = 2_000;
pub const MAX_IMAGES: usize = 4;
pub const MAX_IMAGE_BASE64: usize = 5 * 1024 * 1024;
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": {"elicitation": {"form": {}, "url": {}}},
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
                    let raw = item
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let cut = raw.chars().count() > MAX_DESCRIPTION_CHARS;
                    let mut description: String = raw.chars().take(MAX_DESCRIPTION_CHARS).collect();
                    if cut {
                        description.push('…');
                    }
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

pub struct RenderedCall {
    pub text: String,
    pub images: Vec<(String, String)>,
    pub is_error: bool,
}

pub fn render_call(result: &Value) -> RenderedCall {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut text = String::new();
    let mut images: Vec<(String, String)> = Vec::new();
    let mut full = false;
    if let Some(blocks) = result.get("content").and_then(Value::as_array) {
        for block in blocks {
            let kind = block.get("type").and_then(Value::as_str);
            if full && kind != Some("image") {
                continue;
            }
            let piece = match kind {
                Some("text") => block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                Some("image") => image_piece(block, &mut images),
                Some("audio") => "[audio omitted]".to_owned(),
                Some("resource") => resource_piece(block),
                Some("resource_link") => resource_link_piece(block),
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
                full = true;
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
    if text.is_empty() && images.is_empty() {
        text.push_str("(the server returned no content)");
    }
    RenderedCall {
        text,
        images,
        is_error,
    }
}

fn image_piece(block: &Value, images: &mut Vec<(String, String)>) -> String {
    if images.len() >= MAX_IMAGES {
        return "[further images were omitted]".to_owned();
    }
    match image_of(block) {
        Ok(image) => {
            images.push(image);
            String::new()
        }
        Err(reason) => format!("[image omitted: {reason}]"),
    }
}

fn image_of(block: &Value) -> Result<(String, String), &'static str> {
    let media_type = block
        .get("mimeType")
        .and_then(Value::as_str)
        .or_else(|| block.get("mediaType").and_then(Value::as_str))
        .unwrap_or_default();
    if !IMAGE_TYPES.contains(&media_type) {
        return Err("the image type is not supported");
    }
    let data = block
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if data.is_empty() {
        return Err("the image has no data");
    }
    if data.len() > MAX_IMAGE_BASE64 {
        return Err("the image is too large");
    }
    Ok((media_type.to_owned(), data.to_owned()))
}

fn resource_piece(block: &Value) -> String {
    if let Some(text) = block.pointer("/resource/text").and_then(Value::as_str) {
        return text.to_owned();
    }
    if let Some(blob) = block.pointer("/resource/blob").and_then(Value::as_str) {
        return format!(
            "[resource: {} ({} bytes of base64 data)]",
            resource_uri(block),
            blob.len()
        );
    }
    format!("[resource: {}]", resource_uri(block))
}

fn resource_link_piece(block: &Value) -> String {
    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
    let uri = block.get("uri").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() {
        format!("[resource link: {uri}]")
    } else {
        format!("[resource link: {name} ({uri})]")
    }
}

fn resource_uri(block: &Value) -> &str {
    block
        .pointer("/resource/uri")
        .and_then(Value::as_str)
        .unwrap_or("")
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
        let rendered = render_call(&json!({
            "content": [{"type": "text", "text": "one"}, {"type": "text", "text": "two"}],
            "isError": true
        }));
        assert_eq!(rendered.text, "one\ntwo");
        assert!(rendered.is_error);
        assert_eq!(rendered.images.len(), 0);
    }

    #[test]
    fn an_image_block_is_kept_as_an_image() {
        let rendered = render_call(&json!({
            "content": [
                {"type": "text", "text": "the page"},
                {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="}
            ]
        }));
        assert_eq!(rendered.text, "the page");
        assert_eq!(rendered.images.len(), 1);
        assert_eq!(rendered.images[0].0, "image/png");
        assert_eq!(rendered.images[0].1, "iVBORw0KGgo=");
    }

    #[test]
    fn an_image_only_call_has_no_text() {
        let rendered = render_call(&json!({
            "content": [{"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="}]
        }));
        assert_eq!(rendered.text, "");
        assert_eq!(rendered.images.len(), 1);
    }

    #[test]
    fn an_image_after_a_long_text_is_still_kept() {
        let long = "x".repeat(MAX_OUTPUT_CHARS + 10);
        let rendered = render_call(&json!({
            "content": [
                {"type": "text", "text": long},
                {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="}
            ]
        }));
        assert!(rendered.text.ends_with("cut]"));
        assert_eq!(rendered.images.len(), 1);
    }

    #[test]
    fn an_unsupported_image_type_is_named_and_dropped() {
        let rendered = render_call(&json!({
            "content": [{"type": "image", "mimeType": "image/tiff", "data": "AA=="}]
        }));
        assert_eq!(rendered.images.len(), 0);
        assert!(rendered.text.contains("image omitted"));
    }

    #[test]
    fn a_resource_with_text_is_rendered_as_its_text() {
        let rendered = render_call(&json!({
            "content": [{"type": "resource", "resource": {
                "uri": "file:///a.txt", "text": "hello"
            }}]
        }));
        assert_eq!(rendered.text, "hello");
    }

    #[test]
    fn a_resource_link_names_its_target() {
        let rendered = render_call(&json!({
            "content": [{"type": "resource_link", "name": "notes", "uri": "file:///notes.txt"}]
        }));
        assert!(rendered.text.contains("notes"));
        assert!(rendered.text.contains("file:///notes.txt"));
    }

    #[test]
    fn a_long_output_is_cut() {
        let long = "x".repeat(MAX_OUTPUT_CHARS + 10);
        let rendered = render_call(&json!({"content": [{"type": "text", "text": long}]}));
        assert!(rendered.text.chars().count() <= MAX_OUTPUT_CHARS + 60);
        assert!(rendered.text.ends_with("cut]"));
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
