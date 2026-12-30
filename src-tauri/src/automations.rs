use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use bh_config::AutomationSettings;
use bh_types::ipc::{CloseReason, StreamFrame};
use serde_json::json;

use crate::{commands::AppState, headless, turn::FrameSink};

const TICK_SECONDS: u64 = 30;
const CONVERSATION_FIRST: u64 = 30;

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

static WATCHED: Mutex<BTreeMap<String, Seen>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    place: String,
    stamp: u64,
}

fn note_stamp(seen: &mut BTreeMap<String, Seen>, id: &str, now: Seen) -> bool {
    match seen.get_mut(id) {
        Some(before) if before.place == now.place => {
            let changed = before.stamp != now.stamp;
            before.stamp = now.stamp;
            changed
        }
        _ => {
            seen.insert(id.to_owned(), now);
            false
        }
    }
}

async fn stamp(root: &Path, pattern: &str) -> Option<Seen> {
    let place = format!("{}\n{pattern}", root.display());
    let (root, pattern) = (root.to_owned(), pattern.to_owned());
    tokio::task::spawn_blocking(move || bh_tools::watch_stamp(&root, &pattern).ok())
        .await
        .ok()
        .flatten()
        .map(|stamp| Seen { place, stamp })
}

async fn files_changed(item: &AutomationSettings, settings: &bh_config::Settings) -> bool {
    let Some(pattern) = item.watch.as_deref() else {
        return true;
    };
    let Ok(Some(root)) = project_of(item, &settings.projects) else {
        return false;
    };
    let Some(now) = stamp(&root, pattern).await else {
        return false;
    };
    note_stamp(
        &mut WATCHED.lock().unwrap_or_else(PoisonError::into_inner),
        &item.id,
        now,
    )
}

fn forget_unwatched(automations: &[AutomationSettings]) {
    WATCHED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|id, _| {
            automations
                .iter()
                .any(|item| !item.paused && item.watch.is_some() && item.id == *id)
        });
}

fn due_after(item: &AutomationSettings) -> u64 {
    if item.watch.is_some() {
        0
    } else {
        CONVERSATION_FIRST
    }
}

pub fn mark_ran(item: &mut AutomationSettings, now: u64) {
    item.last_sent = Some(now);
    if item.recurring {
        item.due = now.saturating_add(u64::from(item.minutes.max(1)) * 60);
    } else {
        item.paused = true;
    }
}

fn title_of(item: &AutomationSettings) -> String {
    let line = item.prompt.lines().find(|line| !line.trim().is_empty());
    let line = line.unwrap_or_default().trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().nth(60).is_some() {
        title.push('…');
    }
    format!("Automation: {title}")
}

fn answer_of(outcome: &Result<headless::Outcome, String>) -> String {
    let (text, problem) = match outcome {
        Ok(outcome) => (
            outcome.text.trim(),
            match &outcome.close {
                CloseReason::Completed { .. } => None,
                CloseReason::Cancelled => Some("The run took too long and was stopped."),
                CloseReason::Failed { error } => Some(error.message.as_str()),
            },
        ),
        Err(message) => ("", Some(message.as_str())),
    };
    match problem {
        Some(problem) if text.is_empty() => format!("The run did not finish: {problem}"),
        Some(problem) => format!("{text}\n\nThe run did not finish: {problem}"),
        None if text.is_empty() => "The run finished without an answer.".to_owned(),
        None => text.to_owned(),
    }
}

fn keep_result(
    store: &bh_store::Store,
    item: &AutomationSettings,
    answer: String,
    now: u64,
) -> Result<String, bh_store::StoreError> {
    let at = i64::try_from(now).ok();
    let message = |role: &str, text: String| bh_store::StoredMessage {
        role: role.to_owned(),
        text,
        blocks: None,
        at,
    };
    let session = store.import_session(
        &title_of(item),
        vec![
            message("user", item.prompt.clone()),
            message("assistant", answer),
        ],
    )?;
    store.set_project(&session, item.project.as_deref())?;
    Ok(session)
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

pub async fn pass(state: &AppState, finished: &(dyn Fn(&str, &str, bool) + Send + Sync)) -> usize {
    let Ok(settings) = state.readable_settings() else {
        return 0;
    };
    let now = now_secs();
    forget_unwatched(&settings.automations);
    let mut due = Vec::new();
    for index in due_indices(&settings.automations, now) {
        let item = &settings.automations[index];
        if item.due <= now.saturating_sub(due_after(item)) && files_changed(item, &settings).await {
            due.push(item.clone());
        }
    }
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
        files_changed(&item, &settings).await;
        if let Err(error) = &outcome {
            tracing::warn!(id = %item.id, %error, "an automation could not run");
        }
        let ok = outcome
            .as_ref()
            .is_ok_and(|outcome| matches!(outcome.close, CloseReason::Completed { .. }));
        if let Some(store) = state.history() {
            match keep_result(store, &item, answer_of(&outcome), now_secs()) {
                Ok(session) => finished(&session, &title_of(&item), ok),
                Err(error) => {
                    tracing::warn!(id = %item.id, %error, "the result of an automation was not saved");
                }
            }
        }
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
            pass(&state, &|session, title, ok| {
                if let Err(error) = app.emit(crate::titles::SESSIONS_CHANGED, session) {
                    tracing::warn!(%error, "the session list was not told about an automation");
                }
                let settings = state.settings();
                let notifications = settings.notifications;
                let body = if ok {
                    "Finished. The result is saved as a new conversation."
                } else {
                    "Did not finish. Open the conversation to see why."
                };
                crate::phone::push(&settings.phone, title.to_owned(), body.to_owned());
                if notifications.enabled {
                    crate::notifications::notify(
                        app.clone(),
                        title.to_owned(),
                        body.to_owned(),
                        notifications.sound,
                    );
                }
            })
            .await;
        }
    });
}

use tauri::{Emitter as _, Manager as _};

pub async fn run_scheduler(state: &AppState) -> Result<(), String> {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(TICK_SECONDS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        pass(state, &|_, _, _| {}).await;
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
            watch: None,
        }
    }

    #[tokio::test]
    async fn a_watching_automation_waits_for_a_change_in_its_files() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a.txt"), "one").unwrap();
        let mut job = item("watching-test", 1, true, false);
        job.project = Some("p".to_owned());
        job.watch = Some("*.txt".to_owned());
        let settings = bh_config::Settings {
            projects: vec![bh_config::ProjectEntry {
                id: "p".to_owned(),
                name: "P".to_owned(),
                path: folder.path().to_string_lossy().into_owned(),
            }],
            ..bh_config::Settings::default()
        };
        assert!(!files_changed(&job, &settings).await);
        assert!(!files_changed(&job, &settings).await);
        std::fs::write(folder.path().join("b.md"), "other").unwrap();
        assert!(!files_changed(&job, &settings).await);
        std::fs::write(folder.path().join("a.txt"), "longer").unwrap();
        assert!(files_changed(&job, &settings).await);
        assert!(!files_changed(&job, &settings).await);
        job.watch = Some("*.md".to_owned());
        assert!(!files_changed(&job, &settings).await);
        job.project = None;
        assert!(!files_changed(&job, &settings).await);
        assert!(files_changed(&item("plain", 1, true, false), &settings).await);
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
    fn a_finished_run_is_kept_as_a_conversation_of_its_project() {
        let folder = tempfile::tempdir().unwrap();
        let store = bh_store::Store::open(&folder.path().join("sessions.db")).unwrap();
        let mut job = item("report", 100, true, false);
        job.prompt = format!("\n{}\nmore", "a".repeat(70));
        job.project = Some("p1".to_owned());
        assert_eq!(title_of(&job), format!("Automation: {}…", "a".repeat(60)));
        let done = Ok(headless::Outcome {
            text: " All good \n".to_owned(),
            close: CloseReason::Completed {
                stop_reason: bh_types::StopReason::EndTurn,
            },
            price: None,
        });
        assert_eq!(answer_of(&done), "All good");
        assert_eq!(
            answer_of(&Err("No model.".to_owned())),
            "The run did not finish: No model."
        );
        let session = keep_result(&store, &job, answer_of(&done), 200).unwrap();
        let messages = store.messages(&session).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].text, "All good");
        let kept = store.list(5).unwrap();
        assert_eq!(kept[0].project.as_deref(), Some("p1"));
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
}
