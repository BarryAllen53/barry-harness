use std::{collections::HashSet, fmt::Write as _};

use bh_store::ToolUse;
use serde::{Deserialize, Serialize};

use crate::{agent, automations::now_secs, commands::AppState};

const REQUESTS: &str = include_str!("../measure/tool_requests.toml");
const DAY_SECS: u64 = 86_400;
const ROWS: usize = 60;

pub struct Options {
    pub days: Option<u64>,
    pub json: bool,
}

#[derive(Deserialize)]
struct Requests {
    request: Vec<Request>,
}

#[derive(Deserialize)]
struct Request {
    tool: String,
    text: String,
}

#[derive(Serialize)]
pub struct Tried {
    pub tool: String,
    pub text: String,
    pub offered: Vec<String>,
    pub passed: bool,
}

pub fn selection() -> Vec<Tried> {
    let requests: Requests =
        toml::from_str(REQUESTS).expect("the bundled tool requests are valid TOML");
    requests
        .request
        .into_iter()
        .map(|request| {
            let offered = agent::offered_tools(&request.text);
            Tried {
                passed: offered.contains(&request.tool),
                tool: request.tool,
                text: request.text,
                offered,
            }
        })
        .collect()
}

pub fn measure(json: bool) -> Result<(), String> {
    let tried = selection();
    if json {
        let text = serde_json::to_string_pretty(&tried).map_err(|error| error.to_string())?;
        println!("{text}");
        return Ok(());
    }
    let passed = tried.iter().filter(|entry| entry.passed).count();
    for entry in tried.iter().filter(|entry| !entry.passed) {
        println!(
            "missed  {}  \"{}\"  offered: {}",
            entry.tool,
            entry.text,
            entry.offered.join(", ")
        );
    }
    println!(
        "{passed} of {} requests were given the right tool. No model was used.",
        tried.len()
    );
    Ok(())
}

pub fn unused(uses: &[ToolUse]) -> Vec<String> {
    let called: HashSet<&str> = uses.iter().map(|entry| entry.name.as_str()).collect();
    agent::tool_names()
        .into_iter()
        .filter(|name| !called.contains(name.as_str()))
        .collect()
}

fn calls(uses: &[ToolUse]) -> usize {
    uses.iter().map(|entry| entry.calls).sum()
}

fn describe(uses: &[ToolUse], unused: &[String], undated: usize) -> String {
    let calls = calls(uses);
    let failed: usize = uses.iter().map(|entry| entry.failed).sum();
    let mut text = format!(
        "{calls} tool calls, {failed} failed, {} different tools and actions\n\n{:>7} {:>7}  tool\n",
        uses.len(),
        "calls",
        "failed"
    );
    for entry in uses.iter().take(ROWS) {
        let action = entry.action.as_deref().unwrap_or_default();
        let _ = writeln!(
            text,
            "{:>7} {:>7}  {} {action}",
            entry.calls, entry.failed, entry.name
        );
    }
    if uses.len() > ROWS {
        let _ = writeln!(text, "{:>17}{} more", "", uses.len() - ROWS);
    }
    if undated > 0 {
        let _ = writeln!(
            text,
            "\n{undated} older calls have no saved time and are not in this list."
        );
    }
    let _ = write!(
        text,
        "\nNever used ({}): {}",
        unused.len(),
        unused.join(", ")
    );
    text
}

pub fn run(state: &AppState, options: &Options) -> Result<(), String> {
    let store = crate::sessions::open(state).map_err(|error| error.message)?;
    let since = options
        .days
        .map(|days| now_secs().saturating_sub(days * DAY_SECS))
        .and_then(|since| i64::try_from(since).ok());
    let uses = store.tool_usage(since);
    let all = store.tool_usage(None);
    let undated = since.map_or(0, |_| {
        calls(&all).saturating_sub(calls(&store.tool_usage(Some(i64::MIN))))
    });
    let unused = unused(&all);
    let text = if options.json {
        serde_json::to_string_pretty(&serde_json::json!({
            "used": uses,
            "unused": unused,
            "calls_without_a_date": undated,
        }))
        .map_err(|error| error.to_string())?
    } else {
        describe(&uses, &unused, undated)
    };
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use bh_store::ToolUse;

    #[test]
    fn the_report_names_used_and_unused_tools() {
        let uses = [ToolUse {
            name: "grep".to_owned(),
            calls: 3,
            failed: 1,
            ..ToolUse::default()
        }];
        let unused = super::unused(&uses);
        assert!(!unused.contains(&"grep".to_owned()));
        assert!(unused.contains(&"database".to_owned()));
        let text = super::describe(&uses, &unused, 5);
        assert!(text.contains("5 older calls"), "{text}");
        assert!(text.starts_with("3 tool calls, 1 failed"), "{text}");
    }

    #[test]
    fn advice_and_requests_name_tools_that_exist() {
        let known = crate::agent::tool_names();
        let tried = super::selection();
        let wanted = tried.iter().map(|tried| tried.tool.as_str());
        for tool in wanted {
            assert!(known.iter().any(|name| name == tool), "{tool}");
        }
        for tool in bh_tools::advised_tools() {
            assert!(known.iter().any(|name| name == tool), "{tool}");
        }
    }
}
