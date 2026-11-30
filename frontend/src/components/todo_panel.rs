use leptos::prelude::*;

use crate::ipc::{TodoItem, TodoStatus};

fn class_for(status: TodoStatus) -> &'static str {
    match status {
        TodoStatus::Pending => "todo-item pending",
        TodoStatus::InProgress => "todo-item in-progress",
        TodoStatus::Completed => "todo-item completed",
    }
}

#[component]
pub fn TodoPanel(todos: RwSignal<Vec<TodoItem>>) -> impl IntoView {
    let done = move || {
        todos.with(|list| {
            list.iter()
                .filter(|item| item.status == TodoStatus::Completed)
                .count()
        })
    };
    let total = move || todos.with(Vec::len);
    view! {
        <Show when=move || { total() > 0 }>
            <details class="todo-panel">
                <summary class="todo-chip">
                    {move || format!("Tasks {}/{}", done(), total())}
                </summary>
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
            </details>
        </Show>
    }
}
