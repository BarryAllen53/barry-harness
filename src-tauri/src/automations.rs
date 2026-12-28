use std::{
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use bh_config::AutomationSettings;
use bh_types::ipc::{CloseReason, StreamFrame};
use serde_json::json;

use crate::{commands::AppState, headless, turn::FrameSink};

const TICK_SECONDS: u64 = 30;
const TASK_NAME: &str = "BarryHarness\\Scheduler";

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

pub fn due_indices(automations: &[AutomationSettings], now: u64) -> Vec<usize> {
    automations
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            !item.paused && item.due > 0 && item.due <= now && !item.prompt.trim().is_empty()
        })
        .map(|(index, _)| index)
        .collect()
}

pub fn mark_ran(item: &mut AutomationSettings, now: u64) {
    item.last_sent = Some(now);
    if item.recurring {
        item.due = now.saturating_add(u64::from(item.minutes.max(1)) * 60);
    } else {
        item.paused = true;
    }
}

struct SilentSink;

impl FrameSink for SilentSink {
    fn send(&self, _frame: StreamFrame) -> Result<(), String> {
        Ok(())
    }
}

fn claim(state: &AppState, id: &str, now: u64) -> Option<AutomationSettings> {
    for _ in 0..3 {
        let base = state.settings_revision();
        let mut settings = state.readable_settings().ok()?;
        let item = settings.automations.iter_mut().find(|item| item.id == id)?;
        if item.paused || item.due == 0 || item.due > now {
            return None;
        }
        mark_ran(item, now);
        let claimed = item.clone();
        if state.replace_settings_at(base, settings).is_ok() {
            return Some(claimed);
        }
    }
    None
}

fn project_of(
    item: &AutomationSettings,
    projects: &[bh_config::ProjectEntry],
) -> Result<Option<PathBuf>, String> {
    let Some(id) = &item.project else {
        return Ok(None);
    };
    projects
        .iter()
        .find(|project| &project.id == id)
        .map(|project| Some(PathBuf::from(&project.path)))
        .ok_or_else(|| "The project of this automation is no longer in Barry.".to_owned())
}

pub async fn pass(state: &AppState) -> usize {
    let Ok(settings) = state.readable_settings() else {
        return 0;
    };
    let now = now_secs();
    let due: Vec<AutomationSettings> = due_indices(&settings.automations, now)
        .into_iter()
        .map(|index| settings.automations[index].clone())
        .collect();
    if due.is_empty() {
        return 0;
    }
    crate::apply_tool_settings(&state.settings());
    let mut ran = 0;
    for candidate in due {
        let Some(item) = claim(state, &candidate.id, now) else {
            continue;
        };
        let outcome = match project_of(&item, &settings.projects) {
            Ok(project) => {
                let options = headless::Options {
                    prompt: item.prompt.clone(),
                    project,
                    provider: None,
                    model: None,
                    allowed_tools: Vec::new(),
                };
                headless::run_once(state, options, Arc::new(SilentSink)).await
            }
            Err(message) => Err(message),
        };
        if let Err(error) = &outcome {
            tracing::warn!(id = %item.id, %error, "an automation could not run");
        }
        let ok =
            outcome.is_ok_and(|outcome| matches!(outcome.close, CloseReason::Completed { .. }));
        crate::audit::record(
            "automation_run",
            json!({
                "id": item.id,
                "recurring": item.recurring,
                "ok": ok,
                "prompt": crate::audit::preview(&item.prompt),
            }),
        );
        tracing::info!(id = %item.id, ok, "automation ran");
        ran += 1;
    }
    ran
}

pub fn spawn(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(TICK_SECONDS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let state = app.state::<AppState>();
            pass(&state).await;
        }
    });
}

use tauri::Manager as _;

pub async fn run_scheduler(state: &AppState) -> Result<(), String> {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(TICK_SECONDS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        pass(state).await;
    }
}

pub fn logon_task_command(executable: &std::path::Path, install: bool) -> (String, Vec<String>) {
    let program = "schtasks".to_owned();
    let exe = executable.display().to_string();
    let args = if install {
        vec![
            "/Create".to_owned(),
            "/F".to_owned(),
            "/SC".to_owned(),
            "ONLOGON".to_owned(),
            "/TN".to_owned(),
            TASK_NAME.to_owned(),
            "/TR".to_owned(),
            format!("\"{exe}\" scheduler"),
        ]
    } else {
        vec![
            "/Delete".to_owned(),
            "/TN".to_owned(),
            TASK_NAME.to_owned(),
            "/F".to_owned(),
        ]
    };
    (program, args)
}

pub fn set_logon_task(install: bool) -> Result<String, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let (program, args) = logon_task_command(&executable, install);
    let mut command = std::process::Command::new(program);
    bh_process::quiet_std(&mut command);
    let output = command
        .args(&args)
        .output()
        .map_err(|error| format!("The sign-in task could not be changed: {error}"))?;
    if output.status.success() {
        Ok(if install {
            "Background automations run after sign-in, even when Barry is closed.".to_owned()
        } else {
            "Background automations no longer start at sign-in.".to_owned()
        })
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(format!("The sign-in task could not be changed: {stderr}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, due: u64, recurring: bool, paused: bool) -> AutomationSettings {
        AutomationSettings {
            id: id.to_owned(),
            prompt: format!("run {id}"),
            minutes: 10,
            recurring,
            paused,
            due,
            project: None,
            last_sent: None,
        }
    }

    #[test]
    fn an_automation_whose_project_is_gone_does_not_run() {
        let projects = [bh_config::ProjectEntry {
            id: "kept".to_owned(),
            name: "Kept".to_owned(),
            path: "C:/kept".to_owned(),
        }];
        let mut due = item("one", 100, false, false);
        assert_eq!(project_of(&due, &projects), Ok(None));
        due.project = Some("kept".to_owned());
        assert_eq!(
            project_of(&due, &projects),
            Ok(Some(PathBuf::from("C:/kept")))
        );
        due.project = Some("gone".to_owned());
        assert!(project_of(&due, &projects).is_err());
    }

    #[test]
    fn a_repeat_without_a_delay_waits_at_least_a_minute() {
        let mut repeating = item("zero", 100, true, false);
        repeating.minutes = 0;
        mark_ran(&mut repeating, 100);
        assert_eq!(repeating.due, 160);
    }

    #[test]
    fn only_unpaused_due_automations_are_picked() {
        let items = vec![
            item("past", 100, false, false),
            item("future", 200, false, false),
            item("paused", 50, true, true),
            item("never", 0, true, false),
            item("exact", 150, true, false),
        ];
        assert_eq!(due_indices(&items, 150), vec![0, 4]);
        assert_eq!(due_indices(&items, 149), vec![0]);
        assert_eq!(due_indices(&[], 10).len(), 0);
    }

    #[test]
    fn an_empty_prompt_is_never_run() {
        let mut blank = item("blank", 10, true, false);
        blank.prompt = "   ".to_owned();
        assert_eq!(due_indices(&[blank], 100).len(), 0);
    }

    #[test]
    fn a_recurring_automation_gets_its_next_time_and_a_one_shot_pauses() {
        let mut again = item("again", 100, true, false);
        mark_ran(&mut again, 1_000);
        assert_eq!(again.last_sent, Some(1_000));
        assert_eq!(again.due, 1_600);
        assert!(!again.paused);

        let mut once = item("once", 100, false, false);
        mark_ran(&mut once, 1_000);
        assert_eq!(once.last_sent, Some(1_000));
        assert!(once.paused);
        assert_eq!(due_indices(&[once], 9_999).len(), 0);
    }

    #[test]
    fn the_logon_task_points_at_this_program_and_the_scheduler() {
        let (program, install) = logon_task_command(
            std::path::Path::new(r"C:\Program Files\Barry\barry.exe"),
            true,
        );
        assert_eq!(program, "schtasks");
        assert!(install.contains(&"/Create".to_owned()));
        assert!(install.contains(&"ONLOGON".to_owned()));
        assert!(
            install
                .iter()
                .any(|arg| arg == r#""C:\Program Files\Barry\barry.exe" scheduler"#),
            "{install:?}"
        );
        let (_, remove) = logon_task_command(
            std::path::Path::new(r"C:\Program Files\Barry\barry.exe"),
            false,
        );
        assert!(remove.contains(&"/Delete".to_owned()));
        assert!(remove.contains(&TASK_NAME.to_owned()));
    }
}
