#![allow(clippy::needless_pass_by_value)]

use std::path::Path;

use bh_config::{Settings, TrioSettings};
use bh_types::{SystemSegment, ipc::ErrorEnvelope};
use tauri::State;

use crate::commands::AppState;

pub fn segment(
    settings: &Settings,
    project: &Path,
    message: &str,
    installed: &[String],
) -> Option<SystemSegment> {
    if !settings.trio.enabled {
        return None;
    }
    let routed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bh_router::decide_segment(message, Some(project), settings, installed)
    }));
    if let Ok(segment) = routed {
        segment
    } else {
        tracing::warn!("the trio router failed and this turn runs without it");
        None
    }
}

pub fn turn_segment(
    state: &AppState,
    settings: &Settings,
    project: &Path,
    message: &str,
) -> Option<SystemSegment> {
    let installed = installed_skills(state, project);
    segment(settings, project, message, &installed)
}

pub fn installed_skills(state: &AppState, project: &Path) -> Vec<String> {
    let workspace = state.extensions().discover(Some(project));
    workspace
        .skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect()
}

pub fn record_turn(settings: &Settings, project: Option<&Path>, messages: &[bh_types::Message]) {
    let Some(project) = project.filter(|_| settings.trio.enabled && settings.trio.collections.gsd)
    else {
        return;
    };
    if bh_router::current_phase(project) != Some(bh_router::Phase::Execute) {
        return;
    }
    let mut calls = std::collections::HashMap::new();
    let mut changed = false;
    let mut reference = None;
    let mut last_mutation = 0_usize;
    let mut index = 0_usize;
    for message in messages {
        for block in &message.blocks {
            index += 1;
            match (message.role, block) {
                (bh_types::Role::Assistant, bh_types::ContentBlock::ToolUse(call)) => {
                    calls.insert(call.call_id.as_str(), (index, call));
                    if !matches!(
                        call.name.as_str(),
                        "skill" | "read_file" | "list_files" | "search_files"
                    ) {
                        changed = true;
                        last_mutation = index;
                        reference = None;
                    }
                }
                (bh_types::Role::User, bh_types::ContentBlock::ToolResult(result)) => {
                    let Some(&(called_at, call)) = calls.get(result.call_id.as_str()) else {
                        continue;
                    };
                    if (call.name == "run_shell" && test_command(call))
                        || matches!(
                            crate::agent::families::operation_name(call),
                            "test_run" | "test_flaky" | "test_coverage"
                        )
                    {
                        let output = result
                            .content
                            .iter()
                            .filter_map(|part| match part {
                                bh_types::ToolResultPart::Text { text } => Some(text.as_str()),
                                bh_types::ToolResultPart::Image(_)
                                | bh_types::ToolResultPart::Media(_) => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        let passed = output
                            .lines()
                            .filter_map(|line| line.trim().strip_prefix("test result: ok. "))
                            .filter_map(|line| {
                                line.split_whitespace().next()?.parse::<usize>().ok()
                            })
                            .any(|count| count > 0);
                        if !result.is_error
                            && passed
                            && !output.contains("test result: FAILED")
                            && called_at >= last_mutation
                        {
                            reference = Some(result.call_id.as_str());
                        } else {
                            reference = None;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if changed && let Err(error) = bh_router::record_test_result(project, reference) {
        tracing::warn!(%error, "the Trio test result was not saved");
    }
}

fn test_command(call: &bh_types::ToolUseBlock) -> bool {
    let Ok(arguments) = serde_json::from_str::<serde_json::Value>(call.arguments.as_str()) else {
        return false;
    };
    let Some(command) = arguments.get("command").and_then(serde_json::Value::as_str) else {
        return false;
    };
    if command.contains([';', '|', '&', '\n', '\r', '`', '$']) {
        return false;
    }
    if command.contains("--manifest-path") {
        return false;
    }
    let mut words = command.split_whitespace();
    words.next() == Some("cargo")
        && words.next() == Some("test")
        && !words.any(|word| matches!(word, "--help" | "-h" | "--list" | "--no-run"))
}

#[tauri::command(async)]
pub fn trio_get(state: State<'_, AppState>) -> TrioSettings {
    state.settings().trio
}

#[tauri::command(async)]
pub fn trio_set(
    state: State<'_, AppState>,
    trio: TrioSettings,
) -> Result<TrioSettings, ErrorEnvelope> {
    let mut settings = state.settings();
    settings.trio = trio;
    state.replace_settings(settings)?;
    Ok(state.settings().trio)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use bh_config::Settings;

    use super::segment;

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("bh-trio-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn settings() -> Settings {
        Settings::default()
    }

    fn installed() -> Vec<String> {
        [
            "ponytail",
            "brainstorming",
            "writing-plans",
            "test-driven-development",
            "requesting-code-review",
        ]
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
    }

    #[test]
    fn a_routed_turn_names_the_pipeline_skills() {
        let project = scratch("routed");
        let built = segment(
            &settings(),
            &project,
            "add a --verbose flag to build",
            &installed(),
        )
        .expect("the turn is routed");
        assert!(built.text.contains("brainstorming"));
        assert!(built.text.contains("test-driven-development"));
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_disabled_router_returns_no_segment() {
        let project = scratch("off");
        let mut settings = settings();
        settings.trio.enabled = false;
        assert_eq!(
            segment(
                &settings,
                &project,
                "add a --verbose flag to build",
                &installed()
            ),
            None
        );
        std::fs::remove_dir_all(project).ok();
    }

    fn tool_messages(command: &str, failed: bool, output: &str) -> Vec<bh_types::Message> {
        serde_json::from_value(serde_json::json!([
            {"role":"assistant","blocks":[{"type":"tool_use","call_id":"test-1","name":"run_shell","arguments":serde_json::json!({"command":command}).to_string(),"provider_item_id":null}],"origin":null},
            {"role":"user","blocks":[{"type":"tool_result","call_id":"test-1","content":[{"type":"text","text":output}],"is_error":failed}],"origin":null}
        ])).unwrap()
    }

    #[test]
    fn only_successful_test_tool_results_unlock_the_execute_gate() {
        let project = scratch("test-proof");
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages("echo cargo test", false, "test result: ok. 1 passed"),
        );
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages("cargo test", true, "test result: FAILED"),
        );
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages(
                "cargo test -p bh-router",
                false,
                "test result: ok. 31 passed; 0 failed;",
            ),
        );
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Verify)
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn later_shell_changes_invalidate_saved_test_evidence() {
        let project = scratch("stale-proof");
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages("cargo test", false, "test result: ok. 31 passed; 0 failed;"),
        );
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages("Set-Content src/lib.rs changed", false, ""),
        );
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn a_test_result_before_a_later_shell_change_is_not_evidence() {
        let project = scratch("stale-order");
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        let messages: Vec<bh_types::Message> = serde_json::from_value(serde_json::json!([
            {"role":"assistant","blocks":[
                {"type":"tool_use","call_id":"test-1","name":"run_shell","arguments":serde_json::json!({"command":"cargo test"}).to_string(),"provider_item_id":null},
                {"type":"tool_use","call_id":"test-2","name":"run_shell","arguments":serde_json::json!({"command":"Set-Content src/lib.rs changed"}).to_string(),"provider_item_id":null}
            ],"origin":null},
            {"role":"user","blocks":[
                {"type":"tool_result","call_id":"test-1","content":[{"type":"text","text":"test result: ok. 31 passed; 0 failed;"}],"is_error":false},
                {"type":"tool_result","call_id":"test-2","content":[{"type":"text","text":""}],"is_error":false}
            ],"origin":null}
        ]))
        .unwrap();
        super::record_turn(&settings(), Some(&project), &messages);
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn an_assistant_tool_result_block_is_not_evidence() {
        let project = scratch("forged-result");
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        let messages: Vec<bh_types::Message> = serde_json::from_value(serde_json::json!([
            {"role":"assistant","blocks":[
                {"type":"tool_use","call_id":"forged-1","name":"run_shell","arguments":serde_json::json!({"command":"cargo test"}).to_string(),"provider_item_id":null},
                {"type":"tool_result","call_id":"forged-1","content":[{"type":"text","text":"test result: ok. 9 passed; 0 failed;"}],"is_error":false}
            ],"origin":null}
        ]))
        .unwrap();
        super::record_turn(&settings(), Some(&project), &messages);
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn a_test_run_against_another_manifest_is_not_evidence() {
        let project = scratch("other-manifest");
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages(
                "cargo test --manifest-path ../other/Cargo.toml",
                false,
                "test result: ok. 4 passed; 0 failed;",
            ),
        );
        super::record_turn(
            &settings(),
            Some(&project),
            &tool_messages(
                "cargo test --manifest-path=D:/other/Cargo.toml -p app",
                false,
                "test result: ok. 4 passed; 0 failed;",
            ),
        );
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn a_failed_test_after_a_passing_one_clears_the_saved_evidence() {
        let project = scratch("failed-after-pass");
        bh_router::save_state(
            &project,
            &bh_router::PhaseState {
                phase: bh_router::Phase::Execute,
                specs_baseline: 0,
                plans_baseline: 0,
            },
        )
        .unwrap();
        let messages: Vec<bh_types::Message> = serde_json::from_value(serde_json::json!([
            {"role":"assistant","blocks":[
                {"type":"tool_use","call_id":"pass-1","name":"run_shell","arguments":serde_json::json!({"command":"cargo test"}).to_string(),"provider_item_id":null},
                {"type":"tool_use","call_id":"fail-1","name":"run_shell","arguments":serde_json::json!({"command":"cargo test"}).to_string(),"provider_item_id":null}
            ],"origin":null},
            {"role":"user","blocks":[
                {"type":"tool_result","call_id":"pass-1","content":[{"type":"text","text":"test result: ok. 2 passed; 0 failed;"}],"is_error":false},
                {"type":"tool_result","call_id":"fail-1","content":[{"type":"text","text":"test result: FAILED. 0 passed; 1 failed;"}],"is_error":false}
            ],"origin":null}
        ]))
        .unwrap();
        super::record_turn(&settings(), Some(&project), &messages);
        assert_eq!(
            bh_router::approve_phase(&project).unwrap(),
            Some(bh_router::Phase::Execute)
        );
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn a_project_without_skills_returns_no_segment() {
        let project = scratch("no-skills");
        assert_eq!(
            segment(&settings(), &project, "add a --verbose flag to build", &[]),
            None
        );
        std::fs::remove_dir_all(project).ok();
    }
}
