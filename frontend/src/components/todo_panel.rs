use leptos::{prelude::*, task::spawn_local};

use crate::ipc::{self, TodoItem, TodoStatus};

const STATES: [(TodoStatus, &str, &str); 3] = [
    (TodoStatus::Pending, "pending", "To do"),
    (TodoStatus::InProgress, "in_progress", "In progress"),
    (TodoStatus::Completed, "completed", "Done"),
];

fn class_for(status: TodoStatus) -> &'static str {
    match status {
        TodoStatus::Pending => "todo-item pending",
        TodoStatus::InProgress => "todo-item in-progress",
        TodoStatus::Completed => "todo-item completed",
    }
}

fn status_from(value: &str) -> TodoStatus {
    STATES
        .iter()
        .find(|(_, known, _)| *known == value)
        .map_or(TodoStatus::Pending, |(status, _, _)| *status)
}

fn kept(steps: Vec<Step>) -> Vec<TodoItem> {
    steps
        .into_iter()
        .filter(|step| !step.text.trim().is_empty())
        .map(|step| TodoItem {
            text: step.text.trim().to_owned(),
            status: step.status,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    key: u64,
    text: String,
    status: TodoStatus,
}

fn step_row(steps: RwSignal<Vec<Step>>, step: Step) -> impl IntoView {
    let key = step.key;
    let change = move |apply: fn(&mut Step, String), value: String| {
        steps.update(|steps| {
            if let Some(step) = steps.iter_mut().find(|step| step.key == key) {
                apply(step, value);
            }
        });
    };
    let shift = move |down: bool| {
        steps.update(|steps| {
            let Some(from) = steps.iter().position(|step| step.key == key) else {
                return;
            };
            let to = if down { from + 1 } else { from.wrapping_sub(1) };
            if to < steps.len() {
                steps.swap(from, to);
            }
        });
    };
    view! {
        <li class="todo-edit">
            <select aria-label="State" on:change=move |event| change(|step, value| step.status = status_from(&value), event_target_value(&event))>
                {STATES
                    .into_iter()
                    .map(|(status, value, label)| view! { <option value=value selected=status == step.status>{label}</option> })
                    .collect_view()}
            </select>
            <input
                class="input"
                type="text"
                maxlength="500"
                aria-label="Step"
                prop:value=step.text
                on:input=move |event| change(|step, value| step.text = value, event_target_value(&event))
            />
            <button type="button" class="button button-quiet" aria-label="Move this step up" title="Move up" on:click=move |_| shift(false)>"\u{2191}"</button>
            <button type="button" class="button button-quiet" aria-label="Move this step down" title="Move down" on:click=move |_| shift(true)>"\u{2193}"</button>
            <button type="button" class="button button-quiet" on:click=move |_| steps.update(|steps| steps.retain(|step| step.key != key))>"Remove"</button>
        </li>
    }
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn TodoPanel(
    todos: RwSignal<Vec<TodoItem>>,
    session: RwSignal<Option<String>>,
    generating: Signal<bool>,
) -> impl IntoView {
    let done = move || {
        todos.with(|list| {
            list.iter()
                .filter(|item| item.status == TodoStatus::Completed)
                .count()
        })
    };
    let total = move || todos.with(Vec::len);
    let editing = RwSignal::new(false);
    let steps = RwSignal::new(Vec::<Step>::new());
    let next = StoredValue::new(0_u64);
    let note = RwSignal::new(None::<String>);
    let key = move || {
        next.update_value(|next| *next += 1);
        next.get_value()
    };
    Effect::new(move |_| {
        session.track();
        editing.set(false);
        note.set(None);
    });
    let edit = move |_| {
        steps.set(
            todos
                .get_untracked()
                .into_iter()
                .map(|item| Step {
                    key: key(),
                    text: item.text,
                    status: item.status,
                })
                .collect(),
        );
        note.set(None);
        editing.set(true);
    };
    let add = move |_| {
        let key = key();
        steps.update(|steps| {
            steps.push(Step {
                key,
                text: String::new(),
                status: TodoStatus::Pending,
            });
        });
    };
    let save = move |_| {
        let Some(id) = session.get_untracked() else {
            return;
        };
        let items = kept(steps.get_untracked());
        spawn_local(async move {
            let saved = ipc::todos_set(&id, &items).await;
            if session.get_untracked().as_ref() != Some(&id) {
                return;
            }
            match saved {
                Ok(saved) => {
                    todos.set(saved);
                    editing.set(false);
                    note.set(Some(
                        if generating.get_untracked() {
                            "Saved. The agent reads the new list at its next step."
                        } else {
                            "Saved. The agent reads the new list with your next message."
                        }
                        .to_owned(),
                    ));
                }
                Err(error) => note.set(Some(error.message)),
            }
        });
    };
    view! {
        <Show when=move || { total() > 0 || editing.get() }>
            <details class="todo-panel">
                <summary class="todo-chip">
                    {move || format!("Tasks {}/{}", done(), total())}
                </summary>
                <Show
                    when=move || editing.get()
                    fallback=move || view! {
                        <ol class="todo-list">
                            {move || {
                                todos
                                    .get()
                                    .into_iter()
                                    .map(|item| {
                                        let class = class_for(item.status);
                                        view! { <li class=class>{item.text}</li> }
                                    })
                                    .collect_view()
                            }}
                        </ol>
                        <button type="button" class="button button-quiet" on:click=edit>"Edit tasks"</button>
                    }
                >
                    <ol class="todo-list">
                        <For each=move || steps.get() key=|step| step.key let:step>
                            {step_row(steps, step)}
                        </For>
                    </ol>
                    <div class="todo-edit-actions">
                        <button type="button" class="button button-quiet" on:click=add>"Add a step"</button>
                        <button type="button" class="button" on:click=save>"Save tasks"</button>
                        <button type="button" class="button button-quiet" on:click=move |_| editing.set(false)>"Cancel"</button>
                    </div>
                </Show>
                {move || note.get().map(|note| view! { <p class="settings-note" role="status">{note}</p> })}
            </details>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{Step, kept, status_from};
    use crate::ipc::TodoStatus;

    #[test]
    fn empty_steps_are_dropped_and_states_are_read_back() {
        let step = |key, text: &str| Step {
            key,
            text: text.to_owned(),
            status: TodoStatus::InProgress,
        };
        let items = kept(vec![step(1, " Build "), step(2, "  ")]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "Build");
        assert_eq!(status_from("completed"), TodoStatus::Completed);
        assert_eq!(status_from("other"), TodoStatus::Pending);
    }
}
