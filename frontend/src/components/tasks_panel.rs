use leptos::{prelude::*, task::spawn_local};

use crate::ipc::{TaskState, TaskView, task_stop, tasks_list};

fn label(state: TaskState) -> &'static str {
    match state {
        TaskState::Running => "running",
        TaskState::Exited { code: Some(0) } => "done",
        TaskState::Exited { .. } => "failed",
        TaskState::Stopped => "stopped",
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn now_ms() -> u64 {
    js_sys::Date::now().max(0.0) as u64
}

fn elapsed(started_ms: u64, now: u64) -> String {
    if started_ms == 0 || now <= started_ms {
        return String::new();
    }
    let seconds = (now - started_ms) / 1_000;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3_600, (seconds % 3_600) / 60)
    }
}

fn refresh(tasks: RwSignal<Vec<TaskView>>, session: RwSignal<Option<String>>) {
    spawn_local(async move {
        let Some(id) = session.get_untracked() else {
            tasks.set(Vec::new());
            return;
        };
        if let Ok(list) = tasks_list(&id).await {
            tasks.set(list);
        }
    });
}

#[component]
pub fn TasksPanel(
    tasks: RwSignal<Vec<TaskView>>,
    session: RwSignal<Option<String>>,
) -> impl IntoView {
    let now = RwSignal::new(now_ms());
    let tick = set_interval_with_handle(
        move || {
            if tasks.with(|list| list.iter().any(|task| task.state == TaskState::Running)) {
                now.set(now_ms());
            }
        },
        std::time::Duration::from_secs(1),
    )
    .ok();
    on_cleanup(move || {
        if let Some(tick) = tick {
            tick.clear();
        }
    });
    let running = move || {
        tasks.with(|list| {
            list.iter()
                .filter(|task| task.state == TaskState::Running)
                .count()
        })
    };
    let stop = move |id: String| {
        spawn_local(async move {
            let Some(session_id) = session.get_untracked() else {
                return;
            };
            let _ = task_stop(&session_id, &id).await;
            refresh(tasks, session);
        });
    };
    view! {
        <Show when=move || !tasks.with(Vec::is_empty)>
            <details class="task-panel">
                <summary class="task-chip">{move || format!("Tasks {}", running())}</summary>
                <ul class="task-list">
                    {move || {
                        let clock = now.get();
                        tasks
                            .get()
                            .into_iter()
                            .map(|task| {
                                let state = label(task.state);
                                let is_running = task.state == TaskState::Running;
                                let id = task.id;
                                let stop_id = id.clone();
                                let name = task.name.clone();
                                let what = task.description.clone().or(task.command.clone());
                                let has_what = what.is_some();
                                let what_text = what.unwrap_or_default();
                                let spent = elapsed(task.started_ms, clock);
                                let bytes = task.bytes;
                                view! {
                                    <li class=format!("task-item {state}")>
                                        <span class="task-id">{id}</span>
                                        <span class="task-name">{name}</span>
                                        <Show when=move || has_what>
                                            <span class="task-description">{what_text.clone()}</span>
                                        </Show>
                                        <span class="task-state">{state}</span>
                                        {(!spent.is_empty())
                                            .then(|| view! { <span class="task-elapsed">{spent}</span> })}
                                        <span class="task-bytes">{format!("{bytes} B")}</span>
                                        {is_running
                                            .then(|| {
                                                view! {
                                                    <button
                                                        type="button"
                                                        class="button button-quiet"
                                                        on:click=move |_| stop(stop_id.clone())
                                                    >
                                                        "Stop"
                                                    </button>
                                                }
                                            })}
                                    </li>
                                }
                            })
                            .collect_view()
                    }}
                </ul>
            </details>
        </Show>
    }
}
