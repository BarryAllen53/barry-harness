#![allow(clippy::needless_pass_by_value)]

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use bh_config::Settings;
use bh_types::ipc::{Attachment, ErrorEnvelope};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Manager as _};

use crate::{
    account, catalog, commands, commands::AppState, errors, extensions, learning, logging,
    providers, remote,
};

fn invalid(message: &str) -> ErrorEnvelope {
    errors::invalid_request(message, "remote")
}

const REMOTE_UNAVAILABLE: [(&str, &str); 26] = [
    (
        "remote_certificate",
        "Manage HTTPS certificates in the desktop application.",
    ),
    (
        "send_prompt",
        "Sending a prompt streams through the remote prompt endpoint instead.",
    ),
    (
        "project_pick",
        "The folder dialog is available only in the Barry desktop app. Add a project from the folder list instead.",
    ),
    (
        "open_external",
        "Opening a link is available only in the Barry desktop app.",
    ),
    (
        "log_open_folder",
        "Opening the log folder is available only in the Barry desktop app.",
    ),
    (
        "custom_agents_list",
        "Listing agent files is available only in the Barry desktop app.",
    ),
    (
        "sign_in",
        "Provider sign-in is available only in the Barry desktop app.",
    ),
    (
        "sign_out",
        "Signing out is available only in the Barry desktop app.",
    ),
    (
        "mcp_oauth_status",
        "MCP sign-in is available only in the Barry desktop app.",
    ),
    (
        "mcp_oauth_sign_in",
        "MCP sign-in is available only in the Barry desktop app.",
    ),
    (
        "mcp_oauth_sign_out",
        "MCP sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_status",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_live",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_sign_in",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_sign_in_wait",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_sign_in_code",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_sign_out",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "claude_install",
        "Installing this sign-in helper is available only in the Barry desktop app.",
    ),
    (
        "codex_status",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_live",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_switch_workspace",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_cancel_switch",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_sign_in",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_sign_in_wait",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_sign_out",
        "This account sign-in is available only in the Barry desktop app.",
    ),
    (
        "codex_install",
        "Installing this sign-in helper is available only in the Barry desktop app.",
    ),
];

fn desktop_only(command: &str) -> ErrorEnvelope {
    match REMOTE_UNAVAILABLE.iter().find(|(name, _)| *name == command) {
        Some((_, message)) => invalid(message),
        None => invalid("This feature is available only in the Barry desktop app."),
    }
}

fn parse<T: DeserializeOwned>(value: Option<&Value>, field: &str) -> Result<T, ErrorEnvelope> {
    let value = value.ok_or_else(|| invalid(&format!("Missing field {field}.")))?;
    serde_json::from_value(value.clone())
        .map_err(|error| invalid(&format!("The field {field} is invalid: {error}")))
}

fn parse_optional<T: DeserializeOwned>(
    value: Option<&Value>,
    field: &str,
) -> Result<Option<T>, ErrorEnvelope> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| invalid(&format!("The field {field} is invalid: {error}"))),
    }
}

fn encode<T: Serialize>(value: T) -> Result<Value, ErrorEnvelope> {
    serde_json::to_value(value).map_err(|error| errors::internal(&error.to_string()))
}

#[allow(clippy::too_many_lines)]
pub async fn invoke(app: &AppHandle, command: &str, args: Value) -> Result<Value, ErrorEnvelope> {
    let state = app.state::<AppState>();
    match command {
        "settings_get" => encode(account::settings_get(state)?),
        "settings_revision" => encode(account::settings_revision(state)),
        "settings_set" => {
            let settings: Settings = parse(args.get("settings"), "settings")?;
            let base: Option<u64> = parse_optional(args.get("base"), "base")?;
            encode(account::settings_set(app.clone(), state, settings, base)?)
        }
        "session_new" => {
            let project: Option<String> = parse_optional(args.get("project"), "project")?;
            encode(crate::sessions::session_new(state, project).await?)
        }
        "session_load" => {
            encode(crate::sessions::session_load(state, parse(args.get("id"), "id")?).await?)
        }
        "session_list" => encode(crate::sessions::session_list(state).await?),
        "session_deleted_list" => encode(crate::sessions::session_deleted_list(state).await?),
        "session_restore" => {
            encode(crate::sessions::session_restore(state, parse(args.get("id"), "id")?).await?)
        }
        "session_delete" => {
            encode(crate::sessions::session_delete(state, parse(args.get("id"), "id")?).await?)
        }
        "session_rename" => encode(
            crate::sessions::session_rename(
                state,
                parse(args.get("id"), "id")?,
                parse(args.get("title"), "title")?,
            )
            .await?,
        ),
        "session_set_project" => encode(
            crate::sessions::session_set_project(
                state,
                parse(args.get("id"), "id")?,
                parse_optional(args.get("project"), "project")?,
            )
            .await?,
        ),
        "session_meter_set" => {
            crate::sessions::session_meter_set(
                state,
                parse(args.get("session"), "session")?,
                parse_optional(args.get("usage"), "usage")?,
                parse_optional(args.get("throughput"), "throughput")?,
            )
            .await?;
            Ok(Value::Null)
        }
        "session_question_clear" => {
            crate::sessions::session_question_clear(state, parse(args.get("session"), "session")?)
                .await?;
            Ok(Value::Null)
        }
        "session_purge" => Err(invalid(
            "Permanent deletion is available only in the Barry desktop app. Move the conversation to the trash instead.",
        )),
        "session_fork" => encode(
            crate::sessions::session_fork(
                state,
                parse(args.get("id"), "id")?,
                parse_optional(args.get("index"), "index")?,
            )
            .await?,
        ),
        "session_export" => encode(
            crate::sessions::session_export(
                state,
                parse(args.get("id"), "id")?,
                parse_optional(args.get("format"), "format")?,
            )
            .await?,
        ),
        "session_import" => {
            encode(crate::sessions::session_import(state, parse(args.get("text"), "text")?).await?)
        }
        "session_flag_set" => encode(
            crate::sessions::session_flag_set(
                state,
                parse(args.get("id"), "id")?,
                parse(args.get("flag"), "flag")?,
                parse(args.get("on"), "on")?,
            )
            .await?,
        ),
        "session_search" => encode(
            crate::sessions::session_search(state, parse(args.get("query"), "query")?).await?,
        ),
        "activity_report" => encode(
            crate::sessions::activity_report(
                state,
                parse_optional(args.get("session"), "session")?,
                parse(args.get("offsetMinutes"), "offsetMinutes")?,
            )
            .await?,
        ),
        "project_files" => encode(
            crate::sessions::project_files(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("query"), "query")?,
            )
            .await?,
        ),
        "rewind_list" => encode(
            crate::sessions::rewind_list(state, parse(args.get("session"), "session")?).await?,
        ),
        "rewind_apply" => encode(
            crate::sessions::rewind_apply(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("index"), "index")?,
                parse(args.get("mode"), "mode")?,
            )
            .await?,
        ),
        "cancel_turn" => {
            commands::cancel_turn(state, parse(args.get("session"), "session")?);
            Ok(Value::Null)
        }
        "steer_prompt" => {
            commands::steer_prompt_from(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("prompt"), "prompt")?,
                commands::ClientSurface::Browser,
            )
            .await?;
            Ok(Value::Null)
        }
        "steer_cancel" => {
            commands::steer_cancel(state, parse(args.get("session"), "session")?);
            Ok(Value::Null)
        }
        "turn_running" => encode(commands::turn_running(
            state,
            parse(args.get("session"), "session")?,
        )),
        "compact_session" => encode(
            commands::compact_session(app.clone(), state, parse(args.get("session"), "session")?)
                .await?,
        ),
        "tool_decide" => {
            commands::tool_decide(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("callId"), "callId")?,
                parse(args.get("decision"), "decision")?,
                parse(args.get("declined"), "declined")?,
            )?;
            Ok(Value::Null)
        }
        "question_answer" => {
            commands::question_answer(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("callId"), "callId")?,
                parse(args.get("answers"), "answers")?,
            )?;
            Ok(Value::Null)
        }
        "question_dismiss" => {
            commands::question_dismiss(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("callId"), "callId")?,
            )?;
            Ok(Value::Null)
        }
        "slash_list" => encode(crate::slash::slash_list(
            state,
            parse(args.get("session"), "session")?,
        )),
        "models_list" => encode(catalog::models_list(app.clone(), state).await?),
        "models_refresh" => encode(
            catalog::models_refresh(
                app.clone(),
                state,
                parse_optional(args.get("provider"), "provider")?,
            )
            .await?,
        ),
        "providers_list" => encode(providers::providers_list(state)),
        "provider_status" => encode(catalog::provider_status(app.clone(), state).await?),
        "custom_provider_save" => encode(providers::custom_provider_save(
            state,
            parse(args.get("spec"), "spec")?,
        )?),
        "custom_provider_delete" => encode(providers::custom_provider_delete(
            state,
            parse(args.get("id"), "id")?,
        )?),
        "provider_enable" => encode(providers::provider_enable(
            state,
            parse(args.get("id"), "id")?,
            parse(args.get("enabled"), "enabled")?,
        )?),
        "credential_state" => encode(account::credential_state(state)?),
        "credential_set" => encode(account::credential_set(
            state,
            parse(args.get("provider"), "provider")?,
            parse(args.get("apiKey"), "apiKey")?,
        )?),
        "credential_delete" => encode(account::credential_delete(
            state,
            parse(args.get("provider"), "provider")?,
        )?),
        "extensions_get" => encode(
            extensions::extensions_get(state, parse_optional(args.get("project"), "project")?)
                .await?,
        ),
        "mcp_sync" => encode(extensions::mcp_sync(state).await?),
        "catalog_list" => encode(extensions::catalog_list(state)),
        "catalog_install" => encode(
            extensions::catalog_install(state, app.clone(), parse(args.get("id"), "id")?).await?,
        ),
        "catalog_remove" => encode(extensions::catalog_remove(
            state,
            app.clone(),
            parse(args.get("id"), "id")?,
        )?),
        "todos_list" => encode(crate::todos::todos_list(
            state,
            parse(args.get("session"), "session")?,
        )),
        "tasks_list" => encode(crate::tasks::tasks_list(
            state,
            parse(args.get("session"), "session")?,
        )),
        "task_output" => encode(crate::tasks::task_output(
            state,
            parse(args.get("session"), "session")?,
            parse(args.get("id"), "id")?,
            parse(args.get("tail"), "tail")?,
        )),
        "task_stop" => encode(crate::tasks::task_stop(
            state,
            parse(args.get("session"), "session")?,
            parse(args.get("id"), "id")?,
        )),
        "learning_list" => encode(learning::learning_list(
            state,
            parse(args.get("project"), "project")?,
        )?),
        "learning_decide" => encode(learning::learning_decide(
            state,
            parse(args.get("project"), "project")?,
            parse(args.get("id"), "id")?,
            parse(args.get("status"), "status")?,
        )?),
        "trio_get" => encode(crate::trio::trio_get(state)),
        "trio_set" => encode(crate::trio::trio_set(
            state,
            parse(args.get("trio"), "trio")?,
        )?),
        "projects_list" => encode(catalog::projects_list(state)),
        "fs_places" => encode(crate::remote::files::places(&state)),
        "fs_list" => encode(crate::remote::files::list(
            &state,
            parse_optional(args.get("path"), "path")?,
        )?),
        "project_add_path" => encode(crate::remote::files::add_project(
            &state,
            &parse::<String>(args.get("path"), "path")?,
        )?),
        "project_remove" => encode(catalog::project_remove(
            state,
            parse(args.get("id"), "id")?,
        )?),
        "project_rename" => encode(catalog::project_rename(
            state,
            parse(args.get("id"), "id")?,
            parse(args.get("name"), "name")?,
        )?),
        "workspace_overview" => encode(
            crate::workspace::workspace_overview(state, parse(args.get("session"), "session")?)
                .await?,
        ),
        "message_figure" => encode(
            crate::figures::message_figure(
                parse(args.get("kind"), "kind")?,
                parse(args.get("source"), "source")?,
            )
            .await?,
        ),
        "message_picture" => encode(
            crate::figures::load_picture(
                state.inner(),
                &parse::<String>(args.get("session"), "session")?,
                parse(args.get("path"), "path")?,
                false,
            )
            .await?,
        ),
        "workspace_publish" => encode(
            crate::publish::workspace_publish(
                state.clone(),
                parse(args.get("session"), "session")?,
                parse(args.get("request"), "request")?,
            )
            .await?,
        ),
        "workspace_diff" => encode(
            crate::workspace::workspace_diff(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("path"), "path")?,
            )
            .await?,
        ),
        "workspace_history" => encode(
            crate::workspace::log::workspace_history(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("skip"), "skip")?,
                parse(args.get("query"), "query")?,
            )
            .await?,
        ),
        "workspace_commit" => encode(
            crate::workspace::log::workspace_commit(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("hash"), "hash")?,
            )
            .await?,
        ),
        "compare_models" => encode(
            crate::workflows::compare::compare_models(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("prompt"), "prompt")?,
                parse(args.get("models"), "models")?,
            )
            .await?,
        ),
        "session_labels_set" => encode(
            crate::sessions::session_labels_set(
                state,
                parse(args.get("id"), "id")?,
                parse(args.get("folder"), "folder")?,
                parse(args.get("tags"), "tags")?,
            )
            .await?,
        ),
        "todos_set" => encode(crate::todos::todos_set(
            state,
            parse(args.get("session"), "session")?,
            parse(args.get("items"), "items")?,
        )?),
        "phone_topic" => encode(crate::phone::phone_topic()),
        "phone_notify" => encode(
            crate::phone::phone_notify(
                state,
                parse(args.get("title"), "title")?,
                parse(args.get("body"), "body")?,
            )
            .await?,
        ),
        "phone_test" => encode(
            crate::phone::phone_test(
                parse(args.get("server"), "server")?,
                parse(args.get("topic"), "topic")?,
            )
            .await?,
        ),
        "workspace_checkout" => encode(
            crate::workspace::workspace_checkout(
                state,
                parse(args.get("session"), "session")?,
                parse(args.get("branch"), "branch")?,
            )
            .await?,
        ),
        "logs_recent" => encode(
            logging::logs_recent(parse(args.get("limit"), "limit")?)
                .await
                .map_err(|message| invalid(&message))?,
        ),
        "logs_info" => encode(logging::logs_info()),
        "logs_clear" => encode(logging::logs_clear().map_err(|message| invalid(&message))?),
        "log_frontend" => {
            logging::log_frontend(
                parse(args.get("level"), "level")?,
                parse(args.get("message"), "message")?,
            );
            Ok(Value::Null)
        }
        "notify" => {
            crate::notifications::notify(
                app.clone(),
                parse(args.get("title"), "title")?,
                parse(args.get("body"), "body")?,
                parse(args.get("sound"), "sound")?,
            );
            Ok(Value::Null)
        }
        "sso_status" => encode(crate::sso::sso_status()),
        "sso_sign_out" => encode(crate::sso::sso_sign_out()?),
        "sso_sign_in" => encode(crate::sso::sso_sign_in(state).await?),
        "update_status" => {
            let updates = app.state::<crate::updater::Updates>();
            encode(crate::updater::update_status(app.clone(), updates))
        }
        "update_check" => {
            let updates = app.state::<crate::updater::Updates>();
            encode(crate::updater::update_check(app.clone(), updates).await?)
        }
        "update_install" => {
            let updates = app.state::<crate::updater::Updates>();
            crate::updater::update_install(app.clone(), state, updates).await?;
            Ok(Value::Null)
        }
        "close_guard_ready" => {
            commands::close_guard_ready(state);
            Ok(Value::Null)
        }
        "finish_close" => Err(invalid(
            "The desktop window can only be closed from the desktop app.",
        )),
        "workflow" => {
            let line: String = parse(args.get("line"), "line")?;
            if let Some(("voice", arg)) = crate::slash::split(&line)
                && !matches!(arg.split_whitespace().next(), Some("setup" | "status"))
            {
                return Err(invalid("Use the browser microphone for remote dictation."));
            }
            let flows = app.state::<crate::workflows::Workflows>();
            encode(
                crate::workflows::workflow_from(
                    state,
                    flows,
                    parse(args.get("session"), "session")?,
                    line,
                    commands::ClientSurface::Browser,
                )
                .await?,
            )
        }
        "remote_status" => encode(remote::status(app)),
        "remote_set_enabled" => encode(remote::set_enabled(
            app,
            parse(args.get("enabled"), "enabled")?,
        )?),
        "remote_set_bind" => encode(remote::set_bind(
            app,
            parse(args.get("bind"), "bind")?,
            parse_optional(args.get("host"), "host")?,
        )?),
        "remote_set_port" => encode(remote::set_port(app, parse(args.get("port"), "port")?)?),
        "remote_set_username" => encode(remote::set_username(
            app,
            parse(args.get("username"), "username")?,
        )?),
        "remote_set_password" => encode(remote::set_password(
            app,
            parse_optional(args.get("password"), "password")?,
            args.get("generate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        )?),
        "remote_generate_password" => encode(remote::generate_password_for(app)?),
        "remote_revoke_sessions" => encode(remote::revoke_sessions(app)?),
        "remote_new_pairing" => encode(remote::new_pairing(
            app,
            parse_optional(args.get("address"), "address")?,
        )?),
        "remote_clear_pairing" => encode(remote::clear_pairing(app)?),
        _ => Err(desktop_only(command)),
    }
}

pub fn stream_prompt(
    app: &AppHandle,
    args: Value,
    sender: tokio::sync::mpsc::Sender<String>,
) -> Result<(), ErrorEnvelope> {
    let session: String = parse(args.get("session"), "session")?;
    let prompt: String = parse(args.get("prompt"), "prompt")?;
    let attachments: Vec<Attachment> =
        parse_optional(args.get("attachments"), "attachments")?.unwrap_or_default();
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| desktop_only(""))?;
    let index = Arc::new(AtomicU64::new(0));
    let channel_index = Arc::clone(&index);
    let channel_sender = sender.clone();
    let finished = Arc::new(AtomicBool::new(false));
    let channel_finished = Arc::clone(&finished);
    let channel = Channel::new(move |body: InvokeResponseBody| {
        if let InvokeResponseBody::Json(json) = body {
            let message = serde_json::from_str::<Value>(&json).unwrap_or(Value::Null);
            let position = channel_index.fetch_add(1, Ordering::SeqCst);
            let closed = message.get("type").and_then(Value::as_str) == Some("closed");
            if channel_sender
                .try_send(format!(
                    "{}\n",
                    json!({ "index": position, "message": message, "end": false })
                ))
                .is_err()
            {
                channel_finished.store(true, Ordering::SeqCst);
                return Err(
                    std::io::Error::other("Remote response queue is full or closed").into(),
                );
            }
            if closed && !channel_finished.swap(true, Ordering::SeqCst) {
                let position = channel_index.fetch_add(1, Ordering::SeqCst);
                let _ = channel_sender
                    .try_send(format!("{}\n", json!({ "index": position, "end": true })));
            }
        }
        Ok(())
    });
    let app = app.clone();
    tokio::spawn(async move {
        let state = app.state::<AppState>();
        let outcome = commands::send_prompt_from(
            window,
            state,
            session,
            prompt,
            attachments,
            channel,
            commands::ClientSurface::Browser,
        )
        .await;
        if let Err(error) = outcome
            && !finished.swap(true, Ordering::SeqCst)
        {
            let position = index.fetch_add(1, Ordering::SeqCst);
            let _ = sender
                .send(format!(
                    "{}\n",
                    json!({ "index": position, "end": true, "error": error })
                ))
                .await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::REMOTE_UNAVAILABLE;
    use crate::app_commands::APP_COMMANDS;

    fn dispatched_commands() -> Vec<String> {
        let source = include_str!("dispatch.rs");
        let start = source
            .find("match command {")
            .expect("invoke matches the command");
        let end = source[start..]
            .find("_ => Err(desktop_only(command))")
            .map(|offset| start + offset)
            .expect("invoke falls back to desktop_only");
        source[start..end]
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("        \"")?;
                let (name, tail) = rest.split_once('"')?;
                tail.trim_start()
                    .starts_with("=>")
                    .then(|| name.to_string())
            })
            .collect()
    }

    #[test]
    fn every_desktop_command_is_dispatched_or_listed_as_unavailable() {
        let dispatched = dispatched_commands();
        for command in APP_COMMANDS {
            let handled = dispatched.iter().any(|name| name == command)
                || REMOTE_UNAVAILABLE.iter().any(|(name, _)| *name == command);
            assert!(
                handled,
                "{command} is neither dispatched nor listed in REMOTE_UNAVAILABLE"
            );
        }
    }

    #[test]
    fn unavailable_commands_exist_and_are_not_dispatched() {
        let dispatched = dispatched_commands();
        for (command, message) in REMOTE_UNAVAILABLE {
            assert!(
                APP_COMMANDS.contains(&command),
                "{command} is not a desktop command"
            );
            assert!(
                message.ends_with('.'),
                "{command} needs a full sentence message"
            );
            assert!(
                !dispatched.iter().any(|name| name == command),
                "{command} is dispatched and should not be in REMOTE_UNAVAILABLE"
            );
        }
    }
}
