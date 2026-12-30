pub const APP_COMMANDS: [&str; 122] = [
    "send_prompt",
    "steer_prompt",
    "steer_cancel",
    "compact_session",
    "workflow",
    "compare_models",
    "close_guard_ready",
    "finish_close",
    "cancel_turn",
    "tool_decide",
    "question_answer",
    "question_dismiss",
    "session_meter_set",
    "session_question_clear",
    "extensions_get",
    "mcp_sync",
    "mcp_oauth_status",
    "mcp_oauth_sign_in",
    "mcp_oauth_sign_out",
    "custom_agents_list",
    "sso_status",
    "sso_sign_in",
    "sso_sign_out",
    "catalog_list",
    "catalog_install",
    "catalog_remove",
    "tasks_list",
    "task_output",
    "task_stop",
    "todos_list",
    "todos_set",
    "notify",
    "phone_topic",
    "phone_test",
    "phone_notify",
    "session_new",
    "session_load",
    "session_list",
    "session_deleted_list",
    "session_restore",
    "session_purge",
    "session_delete",
    "session_rename",
    "session_set_project",
    "settings_get",
    "settings_revision",
    "settings_set",
    "trio_get",
    "trio_set",
    "learning_list",
    "learning_decide",
    "credential_state",
    "credential_set",
    "credential_delete",
    "sign_in",
    "sign_out",
    "claude_status",
    "claude_live",
    "claude_sign_in",
    "claude_sign_in_wait",
    "claude_sign_in_code",
    "claude_sign_out",
    "claude_install",
    "codex_status",
    "codex_live",
    "codex_switch_workspace",
    "codex_cancel_switch",
    "codex_sign_in",
    "codex_sign_in_wait",
    "codex_sign_out",
    "codex_install",
    "models_list",
    "models_refresh",
    "provider_status",
    "providers_list",
    "custom_provider_save",
    "custom_provider_delete",
    "provider_enable",
    "project_pick",
    "project_rename",
    "project_remove",
    "projects_list",
    "workspace_overview",
    "workspace_diff",
    "workspace_history",
    "workspace_commit",
    "workspace_publish",
    "message_figure",
    "message_picture",
    "workspace_checkout",
    "update_status",
    "update_check",
    "update_install",
    "slash_list",
    "log_frontend",
    "open_external",
    "log_open_folder",
    "logs_recent",
    "logs_info",
    "logs_clear",
    "rewind_list",
    "rewind_apply",
    "session_fork",
    "session_export",
    "session_import",
    "session_flag_set",
    "session_labels_set",
    "session_search",
    "activity_report",
    "project_files",
    "turn_running",
    "remote_certificate",
    "remote_status",
    "remote_set_enabled",
    "remote_set_bind",
    "remote_set_port",
    "remote_set_username",
    "remote_set_password",
    "remote_generate_password",
    "remote_revoke_sessions",
    "remote_new_pairing",
    "remote_clear_pairing",
];

#[cfg(test)]
mod tests {
    use super::APP_COMMANDS;

    #[test]
    fn every_command_is_registered_in_the_generate_handler() {
        let source = include_str!("main.rs");
        let start = source
            .find("generate_handler![")
            .expect("main.rs registers the handler list");
        let end = source[start..]
            .find("])")
            .map(|offset| start + offset)
            .expect("the handler list closes");
        let block = &source[start..end];
        for command in APP_COMMANDS {
            assert!(
                block.contains(command),
                "{command} is not in generate_handler! in main.rs"
            );
        }
    }

    #[test]
    fn every_registered_handler_is_listed_in_app_commands() {
        let source = include_str!("main.rs");
        let start = source.find("generate_handler![").unwrap();
        let end = source[start..]
            .find("])")
            .map(|offset| start + offset)
            .unwrap();
        for entry in source[start + "generate_handler![".len()..end].split(',') {
            let name = entry.trim().rsplit("::").next().unwrap_or_default();
            if !name.is_empty() {
                assert!(
                    APP_COMMANDS.contains(&name),
                    "{name} is in generate_handler! but not in APP_COMMANDS, so the window cannot call it"
                );
            }
        }
    }

    #[test]
    fn every_command_has_a_permission_in_the_main_capability() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities/main.json");
        let text = std::fs::read_to_string(path).expect("the capability file is readable");
        let value: serde_json::Value =
            serde_json::from_str(&text).expect("the capability file is json");
        let permissions: Vec<&str> = value["permissions"]
            .as_array()
            .expect("the capability has a permissions list")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        for command in APP_COMMANDS {
            let expected = format!("allow-{}", command.replace('_', "-"));
            assert!(
                permissions.iter().any(|permission| *permission == expected),
                "{command} has no {expected} in capabilities/main.json"
            );
        }
    }
}
