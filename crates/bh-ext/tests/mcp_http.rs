use std::time::Duration;

use bh_ext::mcp::Manager;
use bh_types::{McpServerSpec, McpTransport};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "contacts public MCP documentation services for discovery"]
async fn public_documentation_connectors_advertise_tools() {
    let specs: Vec<McpServerSpec> = bh_types::CONNECTORS
        .into_iter()
        .map(|(id, name, url)| {
            serde_json::from_value(
                json!({"id":id,"name":name,"transport":"http","url":url,"timeout_ms":15000}),
            )
            .unwrap()
        })
        .collect();
    let manager = Manager::new();
    manager.sync(&specs, None).await;
    let status = manager.status(&specs).await;
    for server in &status {
        eprintln!("{}: {} tools, {:?}", server.id, server.tools, server.error);
    }
    assert!(
        status
            .iter()
            .all(|server| server.running && server.tools > 0)
    );
}

fn spec(port: u16) -> McpServerSpec {
    McpServerSpec {
        id: "remote".to_owned(),
        name: "Remote".to_owned(),
        transport: McpTransport::Http,
        command: String::new(),
        args: Vec::new(),
        env: Vec::new(),
        url: format!("http://127.0.0.1:{port}/mcp"),
        headers: vec![bh_types::McpVar {
            name: "X-Test".to_owned(),
            value: "yes".to_owned(),
        }],
        enabled: true,
        timeout_ms: 10_000,
        oauth: false,
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 1024];
    let header_end = loop {
        let read = socket.read(&mut chunk).await.unwrap();
        if read == 0 {
            return (String::new(), String::new());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_ascii_lowercase();
    let length = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        let read = socket.read(&mut chunk).await.unwrap();
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    (
        headers,
        String::from_utf8_lossy(&buffer[header_end..]).into_owned(),
    )
}

fn answer(body: &str, sse: bool) -> String {
    let message: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let id = message.get("id").cloned();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if id.is_none() {
        return "HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            .to_owned();
    }
    let result = match method.as_str() {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "remote", "version": "1"}
        }),
        "tools/list" => json!({"tools": [
            {"name": "echo", "description": "Echo", "inputSchema": {"type": "object"}}
        ]}),
        "tools/call" => json!({"content": [{"type": "text", "text": "from http"}]}),
        _ => json!({}),
    };
    let payload = json!({"jsonrpc": "2.0", "id": id.unwrap(), "result": result}).to_string();
    if sse {
        let body = format!("event: message\ndata: {payload}\n\n");
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    } else {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
            payload.len()
        )
    }
}

async fn serve(sse: bool) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let sse = sse;
            tokio::spawn(async move {
                let (headers, body) = read_request(&mut socket).await;
                assert!(headers.contains("x-test: yes"), "{headers}");
                let response = answer(&body, sse);
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    port
}

async fn run(sse: bool) {
    let port = serve(sse).await;
    let manager = Manager::new();
    let report = manager.sync(&[spec(port)], None).await;
    assert_eq!(report.started, 1, "{report:?}");
    let tools = manager.tools().await;
    assert!(tools.iter().any(|tool| tool.name == "mcp__remote__echo"));
    let outcome = manager
        .call("mcp__remote__echo", &json!({}), &CancellationToken::new())
        .await
        .expect("the tool is known")
        .expect("the call works");
    assert_eq!(outcome.text, "from http");
    assert!(!outcome.is_error);
}

#[tokio::test]
async fn a_json_response_is_read() {
    run(false).await;
}

#[tokio::test]
async fn an_event_stream_response_is_read() {
    run(true).await;
}
