use crate::ipc;
use leptos::{prelude::*, task::spawn_local};
use serde::{Deserialize, Serialize};

const TEMPLATES: [(&str, &str); 5] = [
    (
        "Review changes",
        "Review the working tree for regressions and missing tests. Cite files and line numbers. Leave files unchanged.",
    ),
    (
        "Test report",
        "Run the project's existing test suite and summarize any failures, including the shortest command to reproduce each one. Do not change source files.",
    ),
    (
        "Release notes",
        "Draft release notes here from the latest Git tag through HEAD. Separate user-visible changes from maintenance. Do not publish or edit files.",
    ),
    (
        "CI status",
        "Check recent GitHub Actions runs for this repository and summarize failures with links. Do not rerun jobs or post comments.",
    ),
    (
        "Work summary",
        "Summarize recent commits, pending changes and incomplete tracker items. Identify the next actionable task. Leave files unchanged.",
    ),
];

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
struct Schedule {
    prompt: String,
    minutes: u32,
    recurring: bool,
    paused: bool,
    due: u64,
    project: Option<String>,
    #[serde(default)]
    last_sent: Option<u64>,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Date.now returns positive integral milliseconds"
)]
fn now() -> u64 {
    js_sys::Date::now() as u64
}
fn key(session: &str) -> String {
    format!("barry.automations.v1.{session}")
}
fn storage() -> Result<web_sys::Storage, String> {
    window()
        .local_storage()
        .ok()
        .flatten()
        .ok_or_else(|| "Local storage is unavailable.".into())
}
fn read(session: &str) -> Result<Vec<Schedule>, String> {
    let Some(data) = storage()?
        .get_item(&key(session))
        .map_err(|_| "Could not read automations.")?
    else {
        return Ok(Vec::new());
    };
    let rows: Vec<Schedule> =
        serde_json::from_str(&data).map_err(|_| "Could not read saved automations.")?;
    if rows.len() > 20 || rows.iter().any(|row| !valid(&row.prompt, row.minutes)) {
        return Err("Invalid automation data.".into());
    }
    Ok(rows)
}
fn save(session: &str, rows: &[Schedule]) -> Result<(), String> {
    let data = serde_json::to_string(rows).map_err(|_| "Could not encode automations.")?;
    storage()?
        .set_item(&key(session), &data)
        .map_err(|_| "Could not save automations.".into())
}
pub fn forget(session: &str) {
    if let Ok(store) = storage() {
        let _ = store.remove_item(&key(session));
    }
}

fn valid(prompt: &str, minutes: u32) -> bool {
    !prompt.trim().is_empty() && prompt.chars().count() <= 4000 && (1..=525_600).contains(&minutes)
}

pub(crate) fn operate(
    session: &str,
    project: Option<&str>,
    operation: &str,
    arguments: &str,
) -> Result<String, String> {
    let mut rows = read(session)?;
    let args = serde_json::from_str(arguments).map_err(|_| "Invalid schedule arguments.")?;
    let result = change(&mut rows, project, operation, &args, now())?;
    if operation != "automation_list" {
        save(session, &rows)?;
    }
    Ok(result)
}

fn schedule_id(index: usize, row: &Schedule) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    row.hash(&mut hash);
    format!("{index}-{:016x}", hash.finish())
}

fn change(
    rows: &mut Vec<Schedule>,
    project: Option<&str>,
    operation: &str,
    args: &serde_json::Value,
    at: u64,
) -> Result<String, String> {
    let visible = |row: &Schedule| row.project.as_deref() == project;
    if operation == "automation_list" {
        return Ok(serde_json::Value::Array(
            rows.iter()
                .enumerate()
                .filter(|(_, row)| visible(row))
                .map(|(id, row)| serde_json::json!({"id":schedule_id(id,row),"schedule":row}))
                .collect(),
        )
        .to_string());
    }
    let creating = operation == "automation_create";
    let index = if creating {
        if rows.len() >= 20 {
            return Err("The schedule limit is 20.".into());
        }
        rows.len()
    } else {
        rows.iter()
            .enumerate()
            .position(|(i, row)| visible(row) && args["id"] == schedule_id(i, row))
            .ok_or("Unknown schedule. Refresh the list.")?
    };
    if operation == "automation_delete" {
        rows.remove(index);
        return Ok("Schedule deleted.".into());
    }
    if !creating && operation != "automation_update" {
        return Err("Unknown schedule operation.".into());
    }
    let mut row = rows.get(index).cloned().unwrap_or_else(|| Schedule {
        prompt: String::new(),
        minutes: 0,
        recurring: false,
        paused: false,
        due: 0,
        project: project.map(str::to_owned),
        last_sent: None,
    });
    if let Some(v) = args.get("minutes") {
        row.minutes = v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("Invalid delay.")?;
    }
    if let Some(v) = args.get("prompt") {
        v.as_str()
            .ok_or("Invalid prompt.")?
            .trim()
            .clone_into(&mut row.prompt);
    }
    if let Some(v) = args.get("recurring") {
        row.recurring = v.as_bool().ok_or("Invalid recurrence.")?;
    }
    if let Some(v) = args.get("paused") {
        row.paused = v.as_bool().ok_or("Invalid pause state.")?;
    }
    if !valid(&row.prompt, row.minutes) {
        return Err("Use 1 to 525600 minutes and a prompt of 1 to 4000 characters.".into());
    }
    row.due = at.saturating_add(u64::from(row.minutes) * 60000);
    let result = serde_json::json!({"id":schedule_id(index,&row),"schedule":row}).to_string();
    if creating {
        rows.push(row);
    } else {
        rows[index] = row;
    }
    Ok(result)
}

fn next(rows: &[Schedule], project: Option<&str>, at: u64) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, r)| !r.paused && r.project.as_deref() == project && r.due <= at)
        .min_by_key(|(_, r)| r.due)
        .map(|(i, _)| i)
}
fn advance(rows: &mut Vec<Schedule>, index: usize, at: u64) {
    let row = &mut rows[index];
    if row.recurring {
        row.last_sent = Some(at);
        row.due = at.saturating_add(u64::from(row.minutes) * 60000);
    } else {
        rows.remove(index);
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "JavaScript Date uses IEEE 754 milliseconds"
)]
fn date(ms: u64) -> String {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64))
        .to_locale_string("default", &wasm_bindgen::JsValue::UNDEFINED)
        .into()
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn Automations(
    session: String,
    project: RwSignal<Option<String>>,
    ready: Callback<(), bool>,
    send: Callback<String, bool>,
) -> impl IntoView {
    let id = StoredValue::new(session);
    let initial = read(&id.get_value());
    let note = RwSignal::new(initial.as_ref().err().cloned().unwrap_or_default());
    let rows = RwSignal::new(initial.unwrap_or_default());
    let opened = RwSignal::new(false);
    let prompt = RwSignal::new(String::new());
    let minutes = RwSignal::new("60".to_owned());
    let recurring = RwSignal::new(false);
    let editing = RwSignal::new(None::<usize>);
    let checking = RwSignal::new(false);
    let commit = move |updated: Vec<Schedule>| {
        let session = id.get_value();
        match read(&session) {
            Ok(current) if current != rows.get_untracked() => {
                rows.set(current);
                editing.set(None);
                note.set("Schedules changed in another window. Review them and retry.".into());
                return false;
            }
            Err(error) => {
                note.set(error);
                return false;
            }
            _ => {}
        }
        if let Err(error) = save(&session, &updated) {
            note.set(error);
            return false;
        }
        rows.set(updated);
        note.set(String::new());
        true
    };
    let tick = set_interval_with_handle(
        move || {
            if checking.get_untracked() || editing.get_untracked().is_some() || !ready.run(()) {
                return;
            }
            match read(&id.get_value()) {
                Ok(current) => {
                    if current != rows.get_untracked() {
                        rows.set(current);
                    }
                }
                Err(error) => {
                    note.set(error);
                    return;
                }
            }
            if rows
                .with_untracked(|list| next(list, project.get_untracked().as_deref(), now()))
                .is_none()
            {
                return;
            }
            checking.set(true);
            let session = id.get_value();
            spawn_local(async move {
                let idle = matches!(ipc::turn_running(&session).await, Ok(false));
                if checking.try_get_untracked().is_none() {
                    return;
                }
                checking.set(false);
                if !idle || !ready.run(()) || editing.get_untracked().is_some() {
                    return;
                }
                let before = rows.get_untracked();
                let at = now();
                let Some(index) = next(&before, project.get_untracked().as_deref(), at) else {
                    return;
                };
                let text = before[index].prompt.clone();
                let mut updated = before.clone();
                advance(&mut updated, index, at);
                if commit(updated) {
                    if send.run(text) {
                        note.set("Automation sent to this conversation.".into());
                    } else {
                        commit(before);
                    }
                }
            });
        },
        std::time::Duration::from_secs(10),
    );
    if let Ok(handle) = tick {
        on_cleanup(move || handle.clear());
    } else {
        note.set("The automation timer could not start.".into());
    }

    view! {
        <div class="automation">
            <button type="button" class="button button-quiet" aria-expanded=move ||opened.get().to_string()
                on:click=move |_|opened.update(|v|*v= !*v)>
                {move ||rows.with(|list|if list.is_empty(){"Automations".into()}else{format!("Automations ({})",list.len())})}
            </button>
            <section hidden=move ||!opened.get() class="automation-panel" aria-label="Conversation automations"
                on:keydown=move |event|if event.key()=="Escape"{opened.set(false)}>
                <div class="automation-line"><strong>"Conversation automations"</strong>
                <button type="button" class="button button-quiet" on:click=move |_|opened.set(false)>"Close"</button></div>
                <p class="settings-note">"Runs when this conversation is open and idle in the same project. Uses current permissions and model credits. Prompts are stored locally. Keep secrets out."</p>
                <label class="field">"Start from a template"
                    <select on:change=move |event|{
                        if let Ok(index)=event_target_value(&event).parse::<usize>()
                            && let Some((_,text))=TEMPLATES.get(index){
                            prompt.set((*text).to_owned());
                        }
                        event_target::<web_sys::HtmlSelectElement>(&event).set_selected_index(0);
                    }>
                        <option value="">"Custom prompt"</option>
                        {TEMPLATES.iter().enumerate().map(|(index,(name,_))|view!{
                            <option value=index.to_string()>{*name}</option>
                        }).collect_view()}
                    </select>
                </label>
                <label class="field">"Prompt"
                <textarea rows="3" maxlength="4000" placeholder="Review recent changes and summarize risks" prop:value=move ||prompt.get()
                    on:input=move |ev|prompt.set(event_target_value(&ev))></textarea></label>
                <div class="automation-line">
                    <label>"Minutes "<input type="number" min="1" max="525600" prop:value=move ||minutes.get() on:input=move |ev|minutes.set(event_target_value(&ev))/></label>
                    <label><input type="checkbox" prop:checked=move ||recurring.get() on:change=move |ev|recurring.set(event_target_checked(&ev))/>" Repeat"</label>
                    <button class="button" type="button" on:click=move |_|{
                        let mut list=rows.get_untracked();
                        let text=prompt.get_untracked().trim().to_owned();
                        let interval=minutes.get_untracked().parse::<u32>().unwrap_or(0);
                        if !valid(&text,interval){note.set("Enter a prompt and 1–525600 whole minutes.".into());return;}
                        let mut row=Schedule{prompt:text,minutes:interval,recurring:recurring.get_untracked(),paused:false,due:now()+u64::from(interval)*60000,project:project.get_untracked(),last_sent:None};
                        if let Some(index)=editing.get_untracked(){
                            row.paused=list[index].paused;
                            list[index]=row;
                        }else if list.len()<20 {list.push(row);}
                        else {note.set("This conversation already has 20 schedules.".into());return;}
                        if commit(list){prompt.set(String::new());editing.set(None);note.set("Schedule saved.".into());}
                    }>{move ||if editing.get().is_some(){"Save changes"}else{"Schedule"}}</button>
                    <button class="button button-quiet" type="button" hidden=move ||editing.get().is_none() on:click=move |_|{editing.set(None);prompt.set(String::new());}>"Cancel edit"</button>
                </div>
                <p role="status" class="settings-note">{move ||note.get()}</p>
                {move ||rows.get().into_iter().enumerate().map(|(index,row)|{
                    let summary=if row.recurring {format!("Every {} min",row.minutes)}else{"Once".to_owned()};
                    let status=if row.paused {"Paused".into()}else if row.project!=project.get() {"Project changed".into()}else{format!("Next {}",date(row.due))};
                    let body=row.prompt.clone();
                    view!{<div class="automation-item">
                        <div>{body}</div>
                        <p class="settings-note">{format!("{summary} · {status}")}</p>
                        {row.last_sent.map(|at|view!{<p class="settings-note">{format!("Last sent {}",date(at))}</p>})}
                        <div class="automation-line">
                        <button type="button" class="button button-quiet" disabled=move ||editing.get().is_some() on:click=move |_|{
                            let mut list=rows.get_untracked();
                            let item=&mut list[index];
                            item.paused= !item.paused;
                            if !item.paused {item.due=now()+u64::from(item.minutes)*60000;}
                            commit(list);
                        }>{if row.paused{"Resume"}else{"Pause"}}</button>
                        <button type="button" class="button button-quiet" disabled=move ||editing.get().is_some() on:click=move |_|{
                            editing.set(Some(index));prompt.set(row.prompt.clone());minutes.set(row.minutes.to_string());recurring.set(row.recurring);
                        }>"Edit"</button>
                        <button type="button" class="button button-quiet" disabled=move ||editing.get().is_some() on:click=move |_|{
                            let mut list=rows.get_untracked();list.remove(index);commit(list);
                        }>"Remove"</button>
                        </div>
                    </div>}
                }).collect_view()}
            </section>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tools_share_schedules_and_reject_cross_project_changes() {
        let mut rows = Vec::new();
        let create = serde_json::json!({"prompt":"Check build","minutes":2,"recurring":true});
        change(&mut rows, Some("a"), "automation_create", &create, 5).unwrap();
        assert_eq!(next(&rows, Some("a"), 120_005), Some(0));
        let args = serde_json::json!({"id":schedule_id(0,&rows[0]),"paused":true});
        assert!(change(&mut rows, Some("b"), "automation_delete", &args, 20).is_err());
        change(&mut rows, Some("a"), "automation_update", &args, 20).unwrap();
        assert_eq!(next(&rows, Some("a"), 200_000), None);
        assert!(change(&mut rows, Some("a"), "automation_delete", &args, 20).is_err());
        let args = serde_json::json!({"id":schedule_id(0,&rows[0])});
        assert!(
            change(
                &mut rows,
                Some("a"),
                "automation_update",
                &serde_json::json!({"id":args["id"],"minutes":0}),
                20
            )
            .is_err()
        );
        assert_eq!(rows[0].minutes, 2);
        change(&mut rows, Some("a"), "automation_delete", &args, 20).unwrap();
        assert_eq!(rows, Vec::<Schedule>::new());
    }
    #[test]
    fn due_jobs_are_scoped_and_missed_intervals_coalesce() {
        let mut rows = vec![Schedule {
            prompt: "Check".into(),
            minutes: 5,
            paused: false,
            recurring: true,
            due: 10,
            project: None,
            last_sent: None,
        }];
        assert_eq!(next(&rows, Some("other"), 12), None);
        assert_eq!(next(&rows, None, 9), None);
        assert_eq!(next(&rows, None, 1_000_000), Some(0));
        advance(&mut rows, 0, 1_000_000);
        assert_eq!(rows[0].due, 1_300_000);
        rows[0].paused = true;
        assert_eq!(next(&rows, None, 2_000_000), None);
        rows[0].recurring = false;
        advance(&mut rows, 0, 2_000_000);
        assert_eq!(rows, Vec::new());
        assert!(!valid(" ", 2) && !valid("hello", 0));
    }
}
