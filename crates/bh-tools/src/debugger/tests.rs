use std::path::Path;

use serde_json::json;

use super::{Point, parse_point};
use crate::tests::{context, scratch};

const SCRIPT: &str = "function add(left, right) {\n  const total = left + right;\n  return total;\n}\nconst items = { list: [1, 2, 3] };\nlet sum = 0;\nfor (const item of items.list) {\n  sum = add(sum, item);\n}\nconsole.log('sum', sum);\nprocess.exitCode = 4;\n";

struct Closing(&'static str);

impl Drop for Closing {
    fn drop(&mut self) {
        super::forget(self.0);
    }
}

async fn call(ctx: &crate::ToolContext<'_>, name: &str, args: serde_json::Value) -> String {
    let outcome = crate::execute(name, &args.to_string(), ctx).await;
    assert!(!outcome.is_error, "{name}: {}", outcome.content);
    outcome.content
}

#[test]
fn a_breakpoint_names_a_line_and_may_carry_a_condition() {
    let root = scratch();
    std::fs::write(root.join("a.js"), "1").unwrap();
    let (file, point) = parse_point(&root, "a.js:12 if x > 3").unwrap();
    assert!(file.ends_with("a.js"));
    assert_eq!(
        point,
        Point {
            line: 12,
            condition: Some("x > 3".to_owned())
        }
    );
    for wrong in ["a.js", "a.js:0", "missing.js:3", "../a.js:1"] {
        assert!(parse_point(&root, wrong).is_err(), "{wrong}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_node_program_stops_steps_and_shows_its_variables() {
    const SCOPE: &str = "debug-node";
    if !crate::which("node") {
        return;
    }
    let root = scratch();
    std::fs::write(root.join("app.js"), SCRIPT).unwrap();
    let mut ctx = context(&root);
    ctx.scope = SCOPE;
    let _closing = Closing(SCOPE);
    let text = call(
        &ctx,
        "debugger_start",
        json!({"program":"app.js","breakpoints":["app.js:2 if right == 2"]}),
    )
    .await;
    assert!(text.contains("Stopped: breakpoint."), "{text}");
    assert!(text.contains("add at app.js:2"), "{text}");
    assert!(
        text.contains("left = 1") && text.contains("right = 2"),
        "{text}"
    );
    assert!(text.contains("app.js:8"), "{text}");
    let text = call(&ctx, "debugger_step", json!({"action":"over"})).await;
    assert!(
        text.contains("add at app.js:3") && text.contains("total = 3"),
        "{text}"
    );
    let text = call(
        &ctx,
        "debugger_evaluate",
        json!({"expression":"left * 10 + right"}),
    )
    .await;
    assert_eq!(text, "12");
    let text = call(
        &ctx,
        "debugger_inspect",
        json!({"frame":1,"variable":"items/list"}),
    )
    .await;
    assert!(text.contains("1 = 2") && text.contains("2 = 3"), "{text}");
    let text = call(&ctx, "debugger_breakpoints", json!({"remove":["app.js:2"]})).await;
    assert!(text.contains("No breakpoints"), "{text}");
    let text = call(&ctx, "debugger_step", json!({"action":"continue"})).await;
    assert!(text.contains("exit code 4"), "{text}");
    assert!(text.contains("sum 6"), "{text}");
    let after = crate::execute("debugger_step", r#"{"action":"over"}"#, &ctx).await;
    assert!(after.is_error);
    std::fs::remove_dir_all(root).unwrap();
}

fn dart() -> Option<std::path::PathBuf> {
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .flat_map(|folder| {
            [
                folder.join("dart.exe"),
                folder.join("cache/dart-sdk/bin/dart.exe"),
            ]
        })
        .find(|path| Path::is_file(path))
}

#[tokio::test]
async fn a_debug_adapter_stops_steps_and_shows_its_variables() {
    const SCOPE: &str = "debug-dart";
    let Some(dart) = dart() else {
        return;
    };
    let root = scratch();
    std::fs::write(
        root.join("app.dart"),
        "int add(int left, int right) {\n  final total = left + right;\n  return total;\n}\n\nvoid main() {\n  print('sum ${add(2, 3)}');\n}\n",
    )
    .unwrap();
    let mut ctx = context(&root);
    ctx.scope = SCOPE;
    let _closing = Closing(SCOPE);
    let text = call(
        &ctx,
        "debugger_start",
        json!({"program":"app.dart","breakpoints":["app.dart:3"],"adapter":[dart,"debug_adapter"],"wait_ms":60_000}),
    )
    .await;
    assert!(text.contains("add at app.dart:3"), "{text}");
    assert!(
        text.contains("left = 2") && text.contains("total = 5"),
        "{text}"
    );
    let text = call(&ctx, "debugger_evaluate", json!({"expression":"total * 2"})).await;
    assert_eq!(text, "10");
    let text = call(
        &ctx,
        "debugger_step",
        json!({"action":"continue","wait_ms":30_000}),
    )
    .await;
    assert!(
        text.contains("The program ended") && text.contains("sum 5"),
        "{text}"
    );
    std::fs::remove_dir_all(root).unwrap();
}
