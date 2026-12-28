use super::{
    Agent, CallOutcome, ContentBlock, FrameSink, JsonText, ToolCallId, ToolResultPart, ToolSpec,
    ToolUseBlock,
};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const PRELUDE: &str = r"
const invoke = (calls) => {
    const result = JSON.parse(dispatch(JSON.stringify(calls)));
    if (result.error) throw new Error(result.error);
    return result.values.map(entry => {
        if (entry.error) throw new Error(entry.error);
        return entry.text;
    });
};
const call = (name,args={}) => invoke([{name,args}])[0];
const tools = new Proxy({call,parallel:invoke},{
    get(target,key) { return Object.hasOwn(target,key) ? target[key] : args => call(key,args); }
});
";

struct Batch {
    calls: String,
    response: oneshot::Sender<String>,
}

fn evaluate(
    code: &str,
    tx: mpsc::Sender<Batch>,
    cancel: CancellationToken,
    deadline: Instant,
) -> Result<String, String> {
    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(32 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    runtime.set_interrupt_handler(Some(Box::new(move || {
        cancel.is_cancelled() || Instant::now() >= deadline
    })));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;
    context.with(|ctx|{
        let dispatch=Function::new(ctx.clone(),move |calls:String|{
            if calls.len()>128*1024{return json!({"error":"batch exceeds 128 KiB"}).to_string();}
            let (response,rx)=oneshot::channel();
            if tx.blocking_send(Batch{calls,response}).is_err(){return json!({"error":"dispatch unavailable"}).to_string();}
            rx.blocking_recv().unwrap_or_else(|_|json!({"error":"dispatch cancelled"}).to_string())
        }).map_err(|e|e.to_string())?;
        ctx.globals().set("dispatch",dispatch).map_err(|e|e.to_string())?;
        let script=format!("{PRELUDE}\nconst output = (()=>{{'use strict';\n{code}\n}})();\nif (output instanceof Promise) throw new Error('Return a synchronous value'); JSON.stringify(output ?? null)");
        ctx.eval::<String,_>(script).catch(&ctx).map_err(|e|e.to_string())
    })
}

fn prepare(
    raw: &str,
    catalog: &[ToolSpec],
    prefix: &str,
    count: &mut usize,
    workflow: bool,
) -> Result<Vec<ToolUseBlock>, String> {
    let requests: Vec<Value> = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if requests.is_empty() || requests.len() > 8 || *count + requests.len() > 32 {
        return Err("batch size or total call limit exceeded".into());
    }
    let parallel = requests.len() > 1;
    requests
        .iter()
        .map(|request| {
            let name = request["name"].as_str().ok_or("missing tool name")?;
            let args = request.get("args").cloned().unwrap_or_else(|| json!({}));
            if !args.is_object() {
                return Err("args must be an object".into());
            }
            let mut call = ToolUseBlock {
                provider_item_id: None,
                call_id: ToolCallId::new(format!("{prefix}-nested-{}", *count + 1)),
                name: name.into(),
                arguments: JsonText::new(args.to_string()).map_err(|e| e.to_string())?,
            };
            super::families::resolve(&mut call, catalog)?;
            let name = call.name.as_str();
            if !catalog.iter().any(|tool| tool.name == name)
                || super::operations::known(name)
                || (workflow && !matches!(name, "delegate" | "delegate_continue"))
                || (!workflow && matches!(name, "delegate" | "delegate_continue"))
                || matches!(
                    name,
                    "code_mode"
                        | "request_permissions"
                        | "enter_plan_mode"
                        | "plan_ready"
                        | "question"
                        | "tool_search"
                )
            {
                return Err(format!("tool unavailable in code mode: {name}"));
            }
            if parallel && !super::runs_in_parallel(name) {
                return Err(format!("{name} requires a separate call"));
            }
            *count += 1;
            Ok(call)
        })
        .collect()
}

async fn program(
    agent: &Agent<'_>,
    parent: &ToolUseBlock,
    sink: &impl FrameSink,
    catalog: &[ToolSpec],
) -> Result<String, String> {
    let args: Value = serde_json::from_str(parent.arguments.as_str()).map_err(|e| e.to_string())?;
    let code = args["code"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 65536)
        .ok_or("provide up to 64 KiB of JavaScript")?
        .to_owned();
    let (tx, mut rx) = mpsc::channel(1);
    let cancel = agent.cancel.child_token();
    let _guard = cancel.clone().drop_guard();
    let timeout = if parent.name == "workflow_run" {
        7200
    } else {
        120
    };
    let worker = tokio::task::spawn_blocking(move || {
        evaluate(
            &code,
            tx,
            cancel,
            Instant::now() + Duration::from_secs(timeout),
        )
    });
    let mut count = 0;
    while let Some(batch) = rx.recv().await {
        let calls = prepare(
            &batch.calls,
            catalog,
            parent.call_id.as_str(),
            &mut count,
            parent.name == "workflow_run",
        )?;
        let values = futures_util::future::join_all(calls.iter().map(|call| async move {
            if let Some(run) = agent.run {
                run.note_tool();
            }
            match Box::pin(super::execute_call(agent, 0, call, sink, catalog)).await {
                CallOutcome::Result(ContentBlock::ToolResult(result)) => {
                    let text = result
                        .content
                        .into_iter()
                        .filter_map(|part| match part {
                            ToolResultPart::Text { text } => Some(text),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if result.is_error {
                        json!({"error":text})
                    } else {
                        json!({"text":text})
                    }
                }
                _ => json!({"error":"nested tool stopped"}),
            }
        }))
        .await;
        batch
            .response
            .send(json!({"values":values}).to_string())
            .map_err(|_| "runtime stopped")?;
    }
    worker.await.map_err(|e| e.to_string())?
}

pub(super) async fn run(
    agent: &Agent<'_>,
    parent: &ToolUseBlock,
    sink: &impl FrameSink,
    catalog: &[ToolSpec],
) -> bh_tools::ToolOutcome {
    let result = tokio::select! {
        ()=agent.cancel.cancelled()=>Err("code mode cancelled".to_owned()),
        result=tokio::time::timeout(Duration::from_secs(if parent.name=="workflow_run"{7200}else{120}),program(agent,parent,sink,catalog))=>result.unwrap_or_else(|_|Err("code mode timed out".to_owned()))
    };
    bh_tools::ToolOutcome {
        is_error: result.is_err(),
        content: result.unwrap_or_else(|e| e),
        media: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_javascript_has_no_host_globals_and_interrupts_loops() {
        let (tx, _) = mpsc::channel(1);
        let result = evaluate(
            "return [typeof process, typeof fetch, typeof require, 6*7]",
            tx.clone(),
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(result, r#"["undefined","undefined","undefined",42]"#);
        assert!(
            evaluate(
                "while(true){}",
                tx,
                CancellationToken::new(),
                Instant::now() + Duration::from_millis(40)
            )
            .is_err()
        );
    }
    #[test]
    fn workflow_batches_only_allow_delegation() {
        let mut tools = bh_tools::builtins();
        tools.push(crate::subagents::spec());
        let mut count = 0;
        let batch = r#"[{"name":"delegate"},{"name":"delegate"}]"#;
        assert!(prepare(batch, &tools, "a", &mut count, false).is_err());
        assert_eq!(
            prepare(batch, &tools, "a", &mut count, true).unwrap().len(),
            2
        );
        assert!(prepare(r#"[{"name":"run_shell"}]"#, &tools, "a", &mut count, true).is_err());
        let mut count = 31;
        assert!(prepare(batch, &tools, "a", &mut count, true).is_err());
    }
    #[test]
    fn nested_calls_require_catalog_membership_and_respect_batch_limits() {
        let tools = bh_tools::builtins();
        let mut count = 0;
        assert!(prepare(r#"[{"name":"code_mode"}]"#, &tools, "p", &mut count, false).is_err());
        assert!(prepare(r#"[{"name":"read_file"}]"#, &[], "p", &mut count, false).is_err());
        assert!(
            prepare(
                r#"[{"name":"write_file"},{"name":"read_file"}]"#,
                &tools,
                "p",
                &mut count,
                false
            )
            .is_err()
        );
        assert_eq!(
            prepare(
                r#"[{"name":"read_file"},{"name":"grep"}]"#,
                &tools,
                "p",
                &mut count,
                false
            )
            .unwrap()
            .len(),
            2
        );
    }
}
