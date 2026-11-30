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
                        tasks
                            .get()
                            .into_iter()
                            .map(|task| {
                                let state = label(task.state);
                                let is_running = task.state == TaskState::Running;
                                let id = task.id;
                                let stop_id = id.clone();
                                let name = task.name.clone();
                                let bytes = task.bytes;
                                view! {
                                    <li class=format!("task-item {state}")>
                                        <span class="task-id">{id}</span>
                                        <span class="task-name">{name}</span>
                                        <span class="task-state">{state}</span>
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
