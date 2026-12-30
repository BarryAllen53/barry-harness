#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account;
mod acp;
mod agent;
#[cfg(test)]
mod app_commands;
mod app_control;
mod approvals;
mod attachments;
mod audit;
mod automations;
mod background;
mod bounded;
mod catalog;
mod checkpoints;
mod claude_account;
mod cli;
mod coalescer;
mod codex_account;
mod coding_standard;
mod commands;
mod completion;
#[cfg(test)]
mod conformance_tests;
mod context_archive;
mod context_compaction;
mod context_reduction;
mod errors;
mod extensions;
mod figures;
mod graphify;
mod guard;
mod headless;
mod hooks;
mod humanizer;
mod images;
mod learning;
mod local_api;
mod logging;
mod maintenance;
mod measure;
mod media_protocol;
mod menu;
mod messaging;
mod navigation;
mod notifications;
mod phone;
mod price_refresh;
mod privacy;
mod providers;
mod publish;
mod remote;
mod run_context;
mod saver;
mod session;
mod sessions;
mod slash;
mod snapshots;
mod sso;
mod subagents;
mod tasks;
#[cfg(test)]
mod test_dir;
mod titles;
mod todos;
mod tool_report;
mod tool_text;
mod trio;
mod turn;
mod updater;
mod videos;
mod warming;
mod workflows;
mod workspace;

use std::{process::ExitCode, sync::Arc};

use tauri::{Emitter, Manager};

use crate::commands::AppState;

pub(crate) fn apply_tool_settings(settings: &bh_config::Settings) {
    bh_tools::set_enabled(settings.elevated_shell);
    bh_tools::set_sandbox(settings.sandbox == "restricted");
    bh_tools::configure_egress(settings.egress.block_private, &settings.egress.allow_hosts);
    let config =
        std::env::var_os("APPDATA").map(|base| std::path::PathBuf::from(base).join("BarryHarness"));
    bh_tools::configure_format(settings.auto_format, config.as_deref());
    privacy::configure(settings.secret_scanning, settings.zero_data_retention);
    audit::configure(settings.audit_log, None);
    warming::configure(
        settings.idle_warming.enabled && !settings.zero_data_retention,
        settings.idle_warming.interval_minutes,
    );
}

fn sandboxed() -> ExitCode {
    let args = std::env::args_os().skip(2);
    match bh_sandbox::Plan::from_args(args).and_then(|plan| bh_sandbox::run(&plan)) {
        Ok(code) => std::process::exit(code.cast_signed()),
        Err(error) => {
            eprintln!("The command sandbox could not run this command: {error}");
            ExitCode::FAILURE
        }
    }
}

fn close_requested(window: &tauri::Window, event: &tauri::WindowEvent) {
    if window.label() == "main"
        && let tauri::WindowEvent::CloseRequested { api, .. } = event
    {
        if background::hides_on_close(window) {
            api.prevent_close();
            return;
        }
        if !window
            .state::<AppState>()
            .close_guard_ready
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        api.prevent_close();
        if let Err(error) = window.emit("app-close-requested", ()) {
            tracing::warn!(%error, "could not request a safe close");
        }
    }
}

#[allow(clippy::too_many_lines)]
fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(bh_sandbox::COMMAND)) {
        return sandboxed();
    }
    let logging = logging::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("serve") {
        return local_api::serve();
    }
    if let Some(code) = cli::dispatch(&args) {
        return code;
    }
    let webview_guard = tauri::plugin::Builder::<tauri::Wry>::new("webview-guard")
        .on_navigation(|webview, url| {
            let dev_url = tauri::is_dev()
                .then(|| webview.config().build.dev_url.clone())
                .flatten();
            let allowed = navigation::is_app_url(url, dev_url.as_ref());
            if !allowed {
                tracing::warn!(
                    scheme = url.scheme(),
                    "blocked navigation away from the app"
                );
            }
            allowed
        })
        .build();
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _folder| {
            if !background::asked_to_hide(args) {
                background::show(app);
            }
        }))
        .manage(AppState::from_environment())
        .register_uri_scheme_protocol(media_protocol::SCHEME, |_app, request| {
            media_protocol::handle(&request)
        })
        .manage(workflows::Workflows::default())
        .manage(updater::Updates::default())
        .manage(remote::RemoteManager::default())
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main")
                && let Err(error) = window.clear_all_browsing_data()
            {
                tracing::warn!(%error, "the webview cache could not be cleared");
            }
            claude_account::move_old_selection(&app.state::<AppState>());
            let handle = app.handle().clone();
            app.state::<AppState>()
                .messages()
                .set_notifier(Arc::new(move |message| {
                    if let Err(error) = handle.emit("agent-message", message) {
                        tracing::warn!(%error, "the agent message event was not delivered");
                    }
                }));
            let tasks = app.state::<AppState>().tasks();
            let history = app.state::<AppState>().history().cloned();
            let terminal_handle = app.handle().clone();
            tasks.on_terminal(Arc::new(move |session, event| {
                if let Err(error) = terminal_handle.emit("powershell-event", (session, event)) {
                    tracing::warn!(%error, "the PowerShell event was not delivered");
                }
            }));
            let task_handle = app.handle().clone();
            tasks.on_list_change(Arc::new(move |session| {
                if let Err(error) = task_handle.emit("tasks-changed", session) {
                    tracing::warn!(%error, "the task list update was not delivered");
                }
            }));
            let task_handle = app.handle().clone();
            tasks.on_finished(Arc::new(move |finished: tasks::FinishedTask| {
                let note = messaging::task_note(&finished);
                if let Some(store) = &history
                    && let Err(error) = store.push_inbox(&finished.session, note)
                {
                    tracing::warn!(%error, "the finished task could not be kept in the inbox");
                }
                if let Err(error) = task_handle.emit("task-finished", &finished) {
                    tracing::warn!(%error, "the finished task event was not delivered");
                }
            }));
            let started_with = app.state::<AppState>().settings();
            logging::apply(&started_with.logs);
            logging::banner(&started_with);
            std::thread::spawn(|| {
                checkpoints::prune();
                snapshots::prune();
            });
            maintenance::spawn(app.handle().clone());
            automations::spawn(app.handle().clone());
            price_refresh::spawn(app.handle().clone());
            warming::spawn(app.handle().clone());
            notifications::register_app_id();
            updater::spawn_startup_check(app.handle().clone());
            extensions::spawn_first_run(app.handle().clone());
            extensions::spawn_launch_sync(app.handle().clone());
            remote::initialize(app.handle());
            background::start(app.handle())?;
            Ok(())
        })
        .menu(menu::build)
        .on_window_event(close_requested)
        .on_menu_event(|app, event| menu::on_event(app, event.id().as_ref()))
        .plugin(webview_guard)
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            commands::send_prompt,
            commands::steer_prompt,
            commands::steer_cancel,
            commands::compact_session,
            workflows::workflow,
            workflows::compare::compare_models,
            slash::slash_list,
            logging::log_frontend,
            commands::open_external,
            logging::log_open_folder,
            logging::logs_recent,
            logging::logs_info,
            logging::logs_clear,
            sessions::rewind_list,
            sessions::rewind_apply,
            sessions::session_fork,
            sessions::session_export,
            sessions::session_import,
            sessions::session_flag_set,
            sessions::session_labels_set,
            sessions::session_search,
            sessions::activity_report,
            sessions::project_files,
            remote::remote_certificate,
            remote::remote_status,
            remote::remote_set_enabled,
            remote::remote_set_bind,
            remote::remote_set_port,
            remote::remote_set_username,
            remote::remote_set_password,
            remote::remote_generate_password,
            remote::remote_revoke_sessions,
            remote::remote_new_pairing,
            remote::remote_clear_pairing,
            commands::close_guard_ready,
            commands::finish_close,
            commands::cancel_turn,
            commands::turn_running,
            commands::tool_decide,
            commands::question_answer,
            commands::question_dismiss,
            extensions::extensions_get,
            extensions::mcp_sync,
            extensions::mcp_oauth_status,
            extensions::mcp_oauth_sign_in,
            extensions::mcp_oauth_sign_out,
            extensions::custom_agents_list,
            sso::sso_status,
            sso::sso_sign_in,
            sso::sso_sign_out,
            extensions::catalog_list,
            extensions::catalog_install,
            extensions::catalog_remove,
            tasks::tasks_list,
            tasks::task_output,
            tasks::task_stop,
            todos::todos_list,
            todos::todos_set,
            notifications::notify,
            phone::phone_topic,
            phone::phone_test,
            phone::phone_notify,
            account::settings_get,
            account::settings_revision,
            account::settings_set,
            trio::trio_get,
            trio::trio_set,
            learning::learning_list,
            learning::learning_decide,
            account::credential_state,
            account::credential_set,
            account::credential_delete,
            account::sign_in,
            account::sign_out,
            claude_account::claude_status,
            claude_account::claude_live,
            claude_account::claude_sign_in,
            claude_account::claude_sign_in_wait,
            claude_account::claude_sign_in_code,
            claude_account::claude_sign_out,
            claude_account::claude_install,
            codex_account::codex_status,
            codex_account::codex_live,
            codex_account::codex_switch_workspace,
            codex_account::codex_cancel_switch,
            codex_account::codex_sign_in,
            codex_account::codex_sign_in_wait,
            codex_account::codex_sign_out,
            codex_account::codex_install,
            catalog::models_list,
            catalog::models_refresh,
            catalog::provider_status,
            providers::providers_list,
            providers::custom_provider_save,
            providers::custom_provider_delete,
            providers::provider_enable,
            catalog::project_rename,
            catalog::project_pick,
            catalog::project_remove,
            catalog::projects_list,
            sessions::session_new,
            sessions::session_load,
            sessions::session_meter_set,
            sessions::session_question_clear,
            sessions::session_list,
            sessions::session_deleted_list,
            sessions::session_restore,
            sessions::session_purge,
            sessions::session_delete,
            sessions::session_rename,
            sessions::session_set_project,
            workspace::workspace_overview,
            workspace::workspace_diff,
            workspace::log::workspace_history,
            workspace::log::workspace_commit,
            publish::workspace_publish,
            figures::message_figure,
            figures::message_picture,
            workspace::workspace_checkout,
            updater::update_status,
            updater::update_check,
            updater::update_install
        ])
        .build(tauri::generate_context!());
    match result {
        Ok(app) => {
            let mut guard = Some(logging);
            app.run(move |handle, event| {
                if matches!(event, tauri::RunEvent::Exit) {
                    let tasks = handle.state::<AppState>().tasks();
                    tauri::async_runtime::block_on(tasks.shutdown(commands::CLOSE_WAIT));
                    drop(guard.take());
                }
            });
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::error!(%error, "Barry stopped with an error");
            ExitCode::FAILURE
        }
    }
}
