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
        .call(
            "mcp__remote__echo",
            &json!({}),
            &CancellationToken::new(),
            None,
        )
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

fn reply(status: &str, extra: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn serve_sessions() -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let session = Arc::new(AtomicUsize::new(0));
    let answers = tokio::sync::broadcast::Sender::<Value>::new(4);
    let shared = Arc::clone(&session);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let session = Arc::clone(&shared);
            let answers = answers.clone();
            tokio::spawn(async move {
                let (headers, body) = read_request(&mut socket).await;
                let message: Value = serde_json::from_str(&body).unwrap();
                let id = message["id"].clone();
                let headers = headers.to_ascii_lowercase();
                let current = format!("mcp-session-id: s{}\r\n", session.load(Ordering::SeqCst));
                let method = message["method"].as_str().unwrap_or_default();
                if method == "initialize" {
                    let next = session.fetch_add(1, Ordering::SeqCst) + 1;
                    let body = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-06-18"}});
                    let extra = format!("mcp-session-id: s{next}\r\n");
                    let text = reply("200 OK", &extra, &body.to_string());
                    let _ = socket.write_all(text.as_bytes()).await;
                    return;
                }
                if !headers.contains(&current) {
                    let _ = socket
                        .write_all(reply("404 Not Found", "", "").as_bytes())
                        .await;
                    return;
                }
                assert!(
                    headers.contains("mcp-protocol-version: 2025-06-18"),
                    "{headers}"
                );
                if method.is_empty() || message.get("id").is_none() {
                    let _ = answers.send(message);
                    let _ = socket
                        .write_all(reply("202 Accepted", "", "").as_bytes())
                        .await;
                    return;
                }
                if method == "tools/list" {
                    let body = json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [{"name": "ask"}, {"name": "broken"}]}});
                    let _ = socket
                        .write_all(reply("200 OK", "", &body.to_string()).as_bytes())
                        .await;
                    return;
                }
                if message["params"]["name"] == "broken" {
                    let text = reply("503 Service Unavailable", "", r#"{"detail":"busy"}"#);
                    let _ = socket.write_all(text.as_bytes()).await;
                    return;
                }
                let mut incoming = answers.subscribe();
                let question = json!({"jsonrpc": "2.0", "id": 7, "method": "elicitation/create", "params": {"message": "Go?"}});
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: {question}\n\n"
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                let answer = loop {
                    let answer = incoming.recv().await.unwrap();
                    if answer["id"] == 7 {
                        break answer;
                    }
                };
                let result = json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": answer["result"].to_string()}]}});
                let _ = socket
                    .write_all(format!("data: {result}\n\n").as_bytes())
                    .await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            });
        }
    });
    (port, session)
}

#[tokio::test]
async fn a_streamed_question_is_answered_and_a_lost_session_is_renewed() {
    let (port, session) = serve_sessions().await;
    let manager = Manager::new();
    assert_eq!(manager.sync(&[spec(port)], None).await.started, 1);
    let cancel = CancellationToken::new();
    let arguments = json!({});
    for expected in ["first", "second"] {
        let (asker, mut incoming) = tokio::sync::mpsc::unbounded_channel::<bh_ext::mcp::Question>();
        let user = async {
            let question = incoming.recv().await.expect("the server asks");
            assert_eq!(question.params["message"], "Go?");
            question
                .reply
                .send(json!({"action": "accept", "content": {"word": expected}}))
                .unwrap();
        };
        let work = manager.call("mcp__remote__ask", &arguments, &cancel, Some(asker));
        let (outcome, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(work, user) })
                .await
                .expect("the answer does not wait for the stream to end");
        let text = outcome.unwrap().unwrap().text;
        assert!(text.contains(expected), "{text}");
        session.fetch_add(10, std::sync::atomic::Ordering::SeqCst);
    }
    session.fetch_sub(10, std::sync::atomic::Ordering::SeqCst);
    let refused = manager
        .call("mcp__remote__broken", &arguments, &cancel, None)
        .await
        .unwrap()
        .err()
        .unwrap()
        .to_string();
    assert!(refused.contains("503"), "{refused}");
    assert!(refused.contains("busy"), "{refused}");
}
