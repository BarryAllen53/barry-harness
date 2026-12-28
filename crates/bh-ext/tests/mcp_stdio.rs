use bh_ext::mcp::Manager;
use bh_types::{McpServerSpec, McpTransport};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn fixture() -> McpServerSpec {
    McpServerSpec {
        id: "fixture".to_owned(),
        name: "Fixture".to_owned(),
        transport: McpTransport::Stdio,
        command: env!("CARGO_BIN_EXE_mcp-fixture").to_owned(),
        args: Vec::new(),
        env: Vec::new(),
        url: String::new(),
        headers: Vec::new(),
        enabled: true,
        timeout_ms: 15_000,
        oauth: false,
    }
}

#[tokio::test]
async fn a_stdio_server_lists_and_runs_a_tool() {
    let manager = Manager::new();
    let report = manager.sync(&[fixture()], None).await;
    assert_eq!(report.started, 1, "{report:?}");
    assert_eq!(report.failed, 0, "{report:?}");
    let tools = manager.tools().await;
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert!(names.contains(&"mcp__fixture__echo"), "{names:?}");
    let instructions = manager.instructions().await;
    assert_eq!(instructions.len(), 1);
    assert_eq!(instructions[0].0, "fixture");
    assert!(instructions[0].1.contains("Call echo"));
    let outcome = manager
        .call(
            "mcp__fixture__echo",
            &json!({"value": "hi"}),
            &CancellationToken::new(),
            None,
        )
        .await
        .expect("the tool is known")
        .expect("the call works");
    assert!(!outcome.is_error);
    assert_eq!(outcome.text, "hi");
    assert_eq!(outcome.images.len(), 0);
}

#[tokio::test]
async fn a_tool_error_comes_back_as_an_error_result() {
    let manager = Manager::new();
    manager.sync(&[fixture()], None).await;
    let outcome = manager
        .call(
            "mcp__fixture__fail",
            &json!({}),
            &CancellationToken::new(),
            None,
        )
        .await
        .expect("the tool is known")
        .expect("the call works");
    assert!(outcome.is_error);
    assert_eq!(outcome.text, "boom");
}

#[tokio::test]
async fn an_image_result_keeps_the_image() {
    let manager = Manager::new();
    manager.sync(&[fixture()], None).await;
    let outcome = manager
        .call(
            "mcp__fixture__screenshot",
            &json!({}),
            &CancellationToken::new(),
            None,
        )
        .await
        .expect("the tool is known")
        .expect("the call works");
    assert!(!outcome.is_error);
    assert_eq!(outcome.text, "");
    assert_eq!(outcome.images.len(), 1);
    assert_eq!(outcome.images[0].0, "image/png");
    assert_ne!(outcome.images[0].1.len(), 0);
}

#[tokio::test]
async fn an_unknown_tool_name_is_not_an_mcp_call() {
    let manager = Manager::new();
    manager.sync(&[fixture()], None).await;
    assert!(
        manager
            .call(
                "mcp__fixture__missing",
                &json!({}),
                &CancellationToken::new(),
                None
            )
            .await
            .is_none()
    );
}

#[tokio::test]
async fn a_server_that_cannot_start_is_reported_and_forgotten() {
    let manager = Manager::new();
    let mut spec = fixture();
    spec.id = "broken".to_owned();
    spec.command = "this-program-does-not-exist-bh".to_owned();
    let report = manager.sync(&[spec.clone()], None).await;
    assert_eq!(report.failed, 1);
    let status = manager.status(&[spec]).await;
    assert_eq!(status.len(), 1);
    assert!(!status[0].running);
    assert!(status[0].error.is_some());
}

#[tokio::test]
async fn a_stdio_server_lists_and_renders_prompts() {
    let manager = Manager::new();
    manager.sync(&[fixture()], None).await;
    let prompts = manager.list_prompts(None).await;
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0].server, "fixture");
    assert_eq!(prompts[0].name, "review");
    assert_eq!(prompts[0].title.as_deref(), Some("Review changes"));
    assert_eq!(
        prompts[0].description.as_deref(),
        Some("Review the given file")
    );
    assert_eq!(prompts[0].arguments.len(), 2);
    assert_eq!(prompts[0].arguments[0].name, "path");
    assert!(prompts[0].arguments[0].required);
    assert!(!prompts[0].arguments[1].required);
    assert_eq!(prompts[1].name, "empty");
    assert_eq!(prompts[1].arguments.len(), 0);

    let filtered = manager.list_prompts(Some("other")).await;
    assert_eq!(filtered.len(), 0);

    let mut arguments = serde_json::Map::new();
    arguments.insert("path".to_owned(), json!("src/main.rs"));
    let messages = manager
        .get_prompt("fixture", "review", &arguments)
        .await
        .expect("the prompt renders");
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[0].text, "review src/main.rs");
    assert_eq!(messages[1].role, "assistant");
    assert_eq!(messages[1].text, "sure");
    assert!(
        messages[2].text.contains("image/png"),
        "{}",
        messages[2].text
    );

    let messages = manager
        .get_prompt("fixture", "empty", &serde_json::Map::new())
        .await
        .expect("the prompt renders without arguments");
    assert_eq!(messages[0].text, "embedded");

    assert!(
        manager
            .get_prompt("fixture", "missing", &serde_json::Map::new())
            .await
            .is_err()
    );
    assert!(
        manager
            .get_prompt("nope", "review", &arguments)
            .await
            .is_err()
    );

    manager.sync(&[], None).await;
    assert_eq!(manager.list_prompts(None).await.len(), 0);
}

#[tokio::test]
async fn a_stopped_server_loses_its_tools() {
    let manager = Manager::new();
    manager.sync(&[fixture()], None).await;
    let report = manager.sync(&[], None).await;
    assert_eq!(report.stopped, 1);
    assert!(manager.tools().await.is_empty());
}

#[cfg(windows)]
#[tokio::test]
async fn a_batch_launcher_starts_the_server() {
    let directory = std::env::temp_dir().join(format!("bh-ext-launcher-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let launcher = directory.join("fixture.cmd");
    std::fs::write(
        &launcher,
        format!(
            "@echo off\r\n\"{}\" %*\r\n",
            env!("CARGO_BIN_EXE_mcp-fixture")
        ),
    )
    .unwrap();
    let mut spec = fixture();
    spec.command = launcher.display().to_string();
    let manager = Manager::new();
    let report = manager.sync(&[spec], None).await;
    assert_eq!(report.started, 1, "{report:?}");
    let tools = manager.tools().await;
    assert!(
        tools.iter().any(|tool| tool.name == "mcp__fixture__echo"),
        "{:?}",
        tools.iter().map(|tool| &tool.name).collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(directory).ok();
}

#[tokio::test]
async fn a_changed_tool_list_is_read_again_without_a_restart() {
    let manager = Manager::new();
    manager.sync(&[fixture()], None).await;
    manager
        .call(
            "mcp__fixture__echo",
            &json!({"value": "grow"}),
            &CancellationToken::new(),
            None,
        )
        .await
        .expect("the tool is known")
        .expect("the call works");
    let report = manager.sync(&[fixture()], None).await;
    assert_eq!(report.started, 0);
    let names: Vec<String> = manager
        .tools()
        .await
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    assert_eq!(names, ["mcp__fixture__later"]);
    assert!(!manager.knows("mcp__fixture__echo").await);
}

#[tokio::test]
async fn a_server_can_ask_the_user_without_running_out_of_time() {
    let manager = Manager::new();
    let mut spec = fixture();
    spec.timeout_ms = 1_500;
    assert_eq!(manager.sync(&[spec], None).await.started, 1);
    let (asker, mut incoming) = tokio::sync::mpsc::unbounded_channel::<bh_ext::mcp::Question>();
    let user = async {
        let question = incoming.recv().await.expect("the server asks");
        assert_eq!(question.params["message"], "Which colour?");
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let answer = json!({"action": "accept", "content": {"colour": "blue"}});
        question.reply.send(answer).unwrap();
    };
    let cancel = CancellationToken::new();
    let arguments = json!({});
    let work = manager.call("mcp__fixture__ask", &arguments, &cancel, Some(asker));
    let (outcome, ()) = tokio::join!(work, user);
    let text = outcome.unwrap().unwrap().text;
    assert!(text.contains("blue"), "{text}");
    let silent = manager
        .call("mcp__fixture__ask", &arguments, &cancel, None)
        .await
        .unwrap()
        .unwrap();
    assert!(silent.text.contains("cancel"), "{}", silent.text);
}
