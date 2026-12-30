use crate::ipc;
use leptos::{prelude::*, task::spawn_local};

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

const LIMIT: usize = 20;

#[derive(Clone, Debug, Hash, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Schedule {
    prompt: String,
    minutes: u32,
    recurring: bool,
    paused: bool,
    due: u64,
    project: Option<String>,
    last_sent: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    watch: Option<String>,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Date.now returns positive integral milliseconds"
)]
fn now() -> u64 {
    js_sys::Date::now() as u64
}

fn whole_seconds(ms: u64) -> u64 {
    ms / 1000
}

fn rows_from(items: &[ipc::AutomationSettings], project: Option<&str>) -> Vec<Schedule> {
    items
        .iter()
        .filter(|item| item.project.as_deref() == project)
        .map(|item| Schedule {
            prompt: item.prompt.clone(),
            minutes: item.minutes,
            recurring: item.recurring,
            paused: item.paused,
            due: item.due.saturating_mul(1000),
            project: item.project.clone(),
            last_sent: item.last_sent.map(|seconds| seconds.saturating_mul(1000)),
            watch: item.watch.clone(),
        })
        .collect()
}

fn apply_rows(settings: &mut ipc::Settings, project: Option<&str>, rows: &[Schedule]) {
    settings
        .automations
        .retain(|item| item.project.as_deref() != project);
    for (index, row) in rows.iter().enumerate() {
        settings.automations.push(ipc::AutomationSettings {
            id: schedule_id(index, row),
            prompt: row.prompt.clone(),
            minutes: row.minutes,
            recurring: row.recurring,
            paused: row.paused,
            due: whole_seconds(row.due),
            project: row.project.clone(),
            last_sent: row.last_sent.map(whole_seconds),
            watch: row.watch.clone(),
        });
    }
}

fn valid(prompt: &str, minutes: u32) -> bool {
    !prompt.trim().is_empty() && prompt.chars().count() <= 4000 && (1..=525_600).contains(&minutes)
}

async fn store(
    project: Option<&str>,
    expected: &[Schedule],
    rows: &[Schedule],
) -> Result<(), String> {
    let mut settings = ipc::settings_get().await.map_err(|error| error.message)?;
    let current = rows_from(&settings.automations, project);
    if current != expected {
        return Err("Schedules changed in another window. Review them and retry.".into());
    }
    let base = ipc::settings_revision()
        .await
        .map_err(|error| error.message)?;
    apply_rows(&mut settings, project, rows);
    ipc::settings_set(&settings, Some(base))
        .await
        .map_err(|error| error.message)?;
    Ok(())
}

pub(crate) async fn operate(
    project: Option<&str>,
    operation: &str,
    arguments: &str,
) -> Result<String, String> {
    let mut settings = ipc::settings_get().await.map_err(|error| error.message)?;
    let mut rows = rows_from(&settings.automations, project);
    let args = serde_json::from_str(arguments).map_err(|_| "Invalid schedule arguments.")?;
    let result = change(&mut rows, project, operation, &args, now())?;
    if operation != "automation_list" {
        let base = ipc::settings_revision()
            .await
            .map_err(|error| error.message)?;
        apply_rows(&mut settings, project, &rows);
        ipc::settings_set(&settings, Some(base))
            .await
            .map_err(|error| error.message)?;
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
        if rows.len() >= LIMIT {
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
        watch: None,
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
    if let Some(v) = args.get("watch") {
        row.watch = watched(v.as_str().unwrap_or_default());
    }
    if row.watch.is_some() && project.is_none() {
        return Err("Open a project first. Watched files belong to a project.".into());
    }
    if !valid(&row.prompt, row.minutes) {
        return Err("Use 1 to 525600 minutes and a prompt of 1 to 4000 characters.".into());
    }
    row.due = first_due(&row, at);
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
        .filter(|(_, r)| {
            !r.paused && r.watch.is_none() && r.project.as_deref() == project && r.due <= at
        })
        .min_by_key(|(_, r)| r.due)
        .map(|(i, _)| i)
}
fn advance(rows: &mut [Schedule], index: usize, at: u64) {
    let row = &mut rows[index];
    row.last_sent = Some(at);
    if row.recurring {
        row.due = (whole_seconds(at) + u64::from(row.minutes) * 60) * 1000;
    } else {
        row.paused = true;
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

fn due_after(minutes: u32, at: u64) -> u64 {
    (whole_seconds(at) + u64::from(minutes) * 60) * 1000
}

fn watched(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(300).collect())
}

fn first_due(row: &Schedule, at: u64) -> u64 {
    if row.watch.is_some() {
        whole_seconds(at) * 1000
    } else {
        due_after(row.minutes, at)
    }
}

fn describe(row: &Schedule, project: Option<&str>) -> String {
    let status = if row.paused {
        "Paused".to_owned()
    } else if row.project.as_deref() != project {
        "Project changed".to_owned()
    } else if row.watch.is_some() {
        "Watching".to_owned()
    } else {
        format!("Next {}", date(row.due))
    };
    let when = match (&row.watch, row.recurring) {
        (Some(watch), true) => format!("When {watch} changes, at most every {} min", row.minutes),
        (Some(watch), false) => format!("The next time {watch} changes"),
        (None, true) => format!("Every {} min", row.minutes),
        (None, false) => "Once".to_owned(),
    };
    format!("{when} \u{b7} {status}")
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
    let note = RwSignal::new(String::new());
    let rows = RwSignal::new(Vec::<Schedule>::new());
    let opened = RwSignal::new(false);
    let prompt = RwSignal::new(String::new());
    let minutes = RwSignal::new("60".to_owned());
    let recurring = RwSignal::new(false);
    let watch = RwSignal::new(String::new());
    let editing = RwSignal::new(None::<usize>);
    let checking = RwSignal::new(false);

    let commit = move |updated: Vec<Schedule>| {
        let project = project.get_untracked();
        let before = rows.get_untracked();
        rows.set(updated.clone());
        note.set(String::new());
        spawn_local(async move {
            match store(project.as_deref(), &before, &updated).await {
                Ok(()) => editing.set(None),
                Err(error) => {
                    rows.set(before);
                    note.set(error);
                }
            }
        });
    };

    let refresh = move || {
        spawn_local(async move {
            match ipc::settings_get().await {
                Ok(settings) => {
                    let project = project.get_untracked();
                    let current = rows_from(&settings.automations, project.as_deref());
                    if current != rows.get_untracked() {
                        rows.set(current);
                    }
                }
                Err(error) => note.set(error.message),
            }
        });
    };

    spawn_local(async move {
        match ipc::settings_get().await {
            Ok(settings) => {
                let project = project.get_untracked();
                rows.set(rows_from(&settings.automations, project.as_deref()));
            }
            Err(error) => note.set(error.message),
        }
    });

    let tick = set_interval_with_handle(
        move || {
            if checking.get_untracked() || editing.get_untracked().is_some() || !ready.run(()) {
                return;
            }
            if rows
                .with_untracked(|list| next(list, project.get_untracked().as_deref(), now()))
                .is_none()
            {
                refresh();
                return;
            }
            checking.set(true);
            spawn_local(async move {
                let idle = matches!(ipc::turn_running(&id.get_value()).await, Ok(false));
                if checking.try_get_untracked().is_none() {
                    return;
                }
                checking.set(false);
                if !idle || !ready.run(()) || editing.get_untracked().is_some() {
                    return;
                }
                let Ok(settings) = ipc::settings_get().await else {
                    return;
                };
                let project_value = project.get_untracked();
                let before = rows_from(&settings.automations, project_value.as_deref());
                if before != rows.get_untracked() {
                    rows.set(before.clone());
                }
                let at = now();
                let Some(index) = next(&before, project_value.as_deref(), at) else {
                    return;
                };
                let text = before[index].prompt.clone();
                let mut updated = before.clone();
                advance(&mut updated, index, at);
                rows.set(updated.clone());
                match store(project_value.as_deref(), &before, &updated).await {
                    Ok(()) => {
                        if send.run(text) {
                            note.set("Automation sent to this conversation.".into());
                        } else {
                            rows.set(before.clone());
                            if let Err(error) =
                                store(project_value.as_deref(), &before, &before).await
                            {
                                note.set(error);
                            }
                        }
                    }
                    Err(error) => {
                        rows.set(before);
                        note.set(error);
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
                <p class="settings-note">"Runs when this conversation is open and idle in the same project. Otherwise it runs on its own and the result is saved as a new conversation. To run it with the window closed, turn on Running in the background in Settings > Tools and safety. Uses current permissions and model credits. Keep secrets out of prompts."</p>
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
                <label class="field">"Run when files change (optional)"
                <input type="text" maxlength="300" placeholder="src, or docs/*.md" prop:value=move ||watch.get()
                    on:input=move |ev|watch.set(event_target_value(&ev))/></label>
                <p class="settings-note">"With a file, folder or pattern from the project, it runs when something there changes, and Minutes is the shortest time between two runs. The result is always saved as a new conversation. Changes the run makes itself do not start it again."</p>
                <div class="automation-line">
                    <label>"Minutes "<input type="number" min="1" max="525600" prop:value=move ||minutes.get() on:input=move |ev|minutes.set(event_target_value(&ev))/></label>
                    <label><input type="checkbox" prop:checked=move ||recurring.get() on:change=move |ev|recurring.set(event_target_checked(&ev))/>" Repeat"</label>
                    <button class="button" type="button" on:click=move |_|{
                        let mut list=rows.get_untracked();
                        let text=prompt.get_untracked().trim().to_owned();
                        let interval=minutes.get_untracked().parse::<u32>().unwrap_or(0);
                        if !valid(&text,interval){note.set("Enter a prompt and 1–525600 whole minutes.".into());return;}
                        let mut row=Schedule{prompt:text,minutes:interval,recurring:recurring.get_untracked(),paused:false,due:0,project:project.get_untracked(),last_sent:None,watch:watched(&watch.get_untracked())};
                        if row.watch.is_some()&&row.project.is_none(){note.set("Open a project first. Watched files belong to a project.".into());return;}
                        row.due=first_due(&row,now());
                        if let Some(index)=editing.get_untracked(){
                            row.paused=list[index].paused;
                            list[index]=row;
                        }else if list.len()<LIMIT {list.push(row);}
                        else {note.set("This conversation already has 20 schedules.".into());return;}
                        commit(list);prompt.set(String::new());watch.set(String::new());
                    }>{move ||if editing.get().is_some(){"Save changes"}else{"Schedule"}}</button>
                    <button class="button button-quiet" type="button" hidden=move ||editing.get().is_none() on:click=move |_|{editing.set(None);prompt.set(String::new());watch.set(String::new());}>"Cancel edit"</button>
                </div>
                <p role="status" class="settings-note">{move ||note.get()}</p>
                {move ||rows.get().into_iter().enumerate().map(|(index,row)|{
                    let about=describe(&row,project.get().as_deref());
                    let body=row.prompt.clone();
                    view!{<div class="automation-item">
                        <div>{body}</div>
                        <p class="settings-note">{about}</p>
                        {row.last_sent.map(|at|view!{<p class="settings-note">{format!("Last sent {}",date(at))}</p>})}
                        <div class="automation-line">
                        <button type="button" class="button button-quiet" disabled=move ||editing.get().is_some() on:click=move |_|{
                            let mut list=rows.get_untracked();
                            let item=&mut list[index];
                            item.paused= !item.paused;
                            if !item.paused {item.due=first_due(item,now());}
                            commit(list);
                        }>{if row.paused{"Resume"}else{"Pause"}}</button>
                        <button type="button" class="button button-quiet" disabled=move ||editing.get().is_some() on:click=move |_|{
                            editing.set(Some(index));prompt.set(row.prompt.clone());minutes.set(row.minutes.to_string());recurring.set(row.recurring);watch.set(row.watch.clone().unwrap_or_default());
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
        assert_eq!(
            change(
                &mut rows,
                Some("a"),
                "automation_list",
                &serde_json::json!({}),
                20
            )
            .unwrap(),
            format!(
                "[{}]",
                serde_json::json!({"id":schedule_id(0,&rows[0]),"schedule":&rows[0]})
            )
        );
        change(&mut rows, Some("a"), "automation_update", &args, 20).unwrap();
        assert!(rows[0].paused);
        let fresh = serde_json::json!({"id": schedule_id(0, &rows[0])});
        assert!(change(&mut rows, Some("a"), "automation_delete", &fresh, 20).is_ok());
        assert_eq!(rows.len(), 0);
    }
    #[test]
    fn due_jobs_are_scoped_and_missed_intervals_coalesce() {
        let mut r = vec![
            Schedule {
                prompt: "a".into(),
                minutes: 5,
                recurring: true,
                paused: false,
                due: 1000,
                project: Some("p".into()),
                last_sent: None,
                watch: None,
            },
            Schedule {
                prompt: "b".into(),
                minutes: 5,
                recurring: false,
                paused: false,
                due: 500,
                project: Some("q".into()),
                last_sent: None,
                watch: None,
            },
        ];
        assert_eq!(next(&r, Some("p"), 2000), Some(0));
        advance(&mut r, 0, 1_000_000);
        assert_eq!(r[0].due, 1_300_000);
        assert!(next(&r, Some("q"), 100).is_none());
        assert_eq!(r.len(), 2);
    }
    #[test]
    fn watching_schedules_need_a_project_and_wait_for_the_scheduler() {
        let mut rows = Vec::new();
        let create =
            serde_json::json!({"prompt":"Run tests","minutes":5,"recurring":true,"watch":" src "});
        assert!(change(&mut rows, None, "automation_create", &create, 5_000).is_err());
        change(&mut rows, Some("a"), "automation_create", &create, 5_000).unwrap();
        assert_eq!(rows[0].watch.as_deref(), Some("src"));
        assert_eq!(rows[0].due, 5_000);
        assert_eq!(next(&rows, Some("a"), 9_000_000), None);
        let stop = serde_json::json!({"id":schedule_id(0,&rows[0]),"watch":""});
        change(&mut rows, Some("a"), "automation_update", &stop, 5_000).unwrap();
        assert_eq!(rows[0].watch, None);
        assert_eq!(rows[0].due, 305_000);
    }

    #[test]
    fn rows_round_trip_through_settings_in_whole_seconds() {
        let row = Schedule {
            prompt: "check".into(),
            minutes: 30,
            recurring: true,
            paused: false,
            due: 1_700_000_000_000,
            project: Some("p".into()),
            last_sent: Some(1_699_999_000_000),
            watch: Some("src".into()),
        };
        let mut settings = ipc::Settings::default();
        apply_rows(&mut settings, Some("p"), std::slice::from_ref(&row));
        assert_eq!(settings.automations.len(), 1);
        assert_eq!(settings.automations[0].due, 1_700_000_000);
        assert_eq!(rows_from(&settings.automations, Some("p")), vec![row]);
        assert_eq!(rows_from(&settings.automations, Some("other")).len(), 0);
    }
}
