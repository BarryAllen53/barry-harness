use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn main() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut grown = false;
    let mut lines = stdin.lock().lines();
    while let Some(line) = lines.next() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let answer = match method.as_str() {
            "initialize" => Some(json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}, "prompts": {}},
                "serverInfo": {"name": "fixture", "version": "1.0.0"},
                "instructions": "Call echo with a value and it comes back."
            })),
            "tools/list" if grown => Some(json!({"tools": [
                {"name": "later", "description": "Added while running", "inputSchema": {"type": "object"}}
            ]})),
            "tools/list" => Some(json!({"tools": [
                {
                    "name": "echo",
                    "description": "Echo the value back",
                    "inputSchema": {"type": "object", "properties": {"value": {"type": "string"}}, "required": ["value"]}
                },
                {
                    "name": "fail",
                    "description": "Always fails",
                    "inputSchema": {"type": "object", "properties": {}}
                },
                {
                    "name": "ask",
                    "description": "Ask the user for a colour",
                    "inputSchema": {"type": "object", "properties": {}}
                },
                {
                    "name": "screenshot",
                    "description": "Return a one pixel image",
                    "inputSchema": {"type": "object", "properties": {}}
                }
            ]})),
            "tools/call" if message["params"]["name"] == "ask" => {
                let question = json!({"jsonrpc": "2.0", "id": "q-1", "method": "elicitation/create", "params": {
                    "message": "Which colour?",
                    "requestedSchema": {"type": "object", "properties": {"colour": {"type": "string"}}}
                }});
                writeln!(stdout, "{question}")?;
                stdout.flush()?;
                let answer = match lines.next() {
                    Some(line) => serde_json::from_str::<Value>(&line?)?,
                    None => return Ok(()),
                };
                Some(json!({"content": [{"type": "text", "text": answer["result"].to_string()}]}))
            }
            "tools/call" => Some(call(&message)),
            "prompts/list" => Some(json!({"prompts": [
                {
                    "name": "review",
                    "title": "Review changes",
                    "description": "Review the given file",
                    "arguments": [
                        {"name": "path", "description": "File to review", "required": true},
                        {"name": "style", "description": "Tone"}
                    ]
                },
                {"name": "empty", "description": "Needs no arguments"}
            ]})),
            "prompts/get" => get_prompt(&message),
            _ => None,
        };
        let response = answer.map_or_else(
            || json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no such method"}}),
            |result| json!({"jsonrpc": "2.0", "id": id, "result": result}),
        );
        if message
            .pointer("/params/arguments/value")
            .is_some_and(|value| value == "grow")
        {
            grown = true;
            let notice = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
            writeln!(stdout, "{notice}")?;
        }
        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }
    Ok(())
}

fn get_prompt(message: &Value) -> Option<Value> {
    let name = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match name {
        "review" => {
            let path = message
                .pointer("/params/arguments/path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Some(json!({
                "description": "Review the given file",
                "messages": [
                    {"role": "user", "content": {"type": "text", "text": format!("review {path}")}},
                    {"role": "assistant", "content": {"type": "text", "text": "sure"}},
                    {"role": "user", "content": {"type": "image", "mimeType": "image/png", "data": "AA=="}}
                ]
            }))
        }
        "empty" => Some(json!({
            "messages": [{"role": "user", "content": {"type": "resource", "resource": {"uri": "file:///a", "text": "embedded"}}}]
        })),
        _ => None,
    }
}

fn call(message: &Value) -> Value {
    let name = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match name {
        "echo" => {
            let value = message
                .pointer("/params/arguments/value")
                .and_then(Value::as_str)
                .unwrap_or_default();
            json!({"content": [{"type": "text", "text": value}]})
        }
        "fail" => json!({"content": [{"type": "text", "text": "boom"}], "isError": true}),
        "screenshot" => json!({"content": [{
            "type": "image",
            "mimeType": "image/png",
            "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
        }]}),
        _ => json!({"content": [{"type": "text", "text": "no such tool"}], "isError": true}),
    }
}
