use leptos::{ev, html::Input, prelude::*};

use crate::components::conversation::Entry;

fn matching(entries: &[Entry], query: &str) -> Vec<u64> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .filter(|entry| match entry {
            Entry::User { text, .. } | Entry::Notice { text, .. } => {
                text.to_lowercase().contains(&needle)
            }
            Entry::Assistant { state, .. } => state
                .with_untracked(|current| current.view.answer_text())
                .to_lowercase()
                .contains(&needle),
        })
        .map(Entry::id)
        .collect()
}

fn reveal(entries: &[Entry], id: u64, query: &str) {
    let needle = query.trim().to_lowercase();
    for entry in entries {
        if let Entry::Assistant {
            id: known, state, ..
        } = entry
            && *known == id
        {
            let (work, answer) =
                state.with_untracked(super::conversation::AssistantState::work_and_answer);
            if !answer.to_lowercase().contains(&needle)
                && work.to_lowercase().contains(&needle)
                && !state.with_untracked(|current| current.reveal)
            {
                state.update(|current| current.reveal = true);
            }
        }
    }
}

fn mark(id: Option<u64>) {
    let page = document();
    while let Some(element) = page.query_selector(".message.find-current").ok().flatten() {
        if element.class_list().remove_1("find-current").is_err() {
            break;
        }
    }
    if let Some(element) = id.and_then(|id| page.get_element_by_id(&format!("message-{id}"))) {
        if let Err(error) = element.class_list().add_1("find-current") {
            report_warn!("the found message could not be marked: {error:?}");
        }
        element.scroll_into_view();
    }
}

#[component]
pub fn FindBar(entries: RwSignal<Vec<Entry>>, open: RwSignal<bool>) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let position = RwSignal::new(0_usize);
    let input = NodeRef::<Input>::new();
    let found = Memo::new(move |_| {
        if !open.get() {
            return Vec::new();
        }
        query.with(|query| entries.with(|list| matching(list, query)))
    });
    let current = Memo::new(move |_| {
        found.with(|found| {
            let last = found.len().checked_sub(1)?;
            found.get(position.get().min(last)).copied()
        })
    });
    Effect::new(move |_| {
        let current = current.get();
        if let Some(id) = current {
            entries.with_untracked(|list| {
                query.with_untracked(|query| reveal(list, id, query));
            });
        }
        mark(current);
    });
    Effect::new(move |_| {
        if open.get()
            && let Some(input) = input.get()
        {
            let _ = input.focus();
            input.select();
        }
    });
    let step = move |forward: bool| {
        let count = found.with_untracked(Vec::len);
        if count > 0 {
            position.update(|position| {
                let now = (*position).min(count - 1);
                *position = if forward {
                    (now + 1) % count
                } else {
                    (now + count - 1) % count
                };
            });
        }
    };
    let on_keydown = move |event: ev::KeyboardEvent| match event.key().as_str() {
        "Enter" => {
            event.prevent_default();
            step(!event.shift_key());
        }
        "Escape" => {
            event.prevent_default();
            event.stop_propagation();
            open.set(false);
        }
        _ => {}
    };
    let status = move || {
        found.with(|found| {
            if query.with(|query| query.trim().is_empty()) {
                String::new()
            } else if found.is_empty() {
                "No matches".to_owned()
            } else {
                format!(
                    "{} of {} messages",
                    position.get().min(found.len() - 1) + 1,
                    found.len()
                )
            }
        })
    };
    view! {
        <Show when=move || open.get()>
            <div class="find-bar" role="search" on:keydown=on_keydown>
                <input
                    class="input"
                    type="search"
                    placeholder="Find in this conversation"
                    aria-label="Find in this conversation"
                    node_ref=input
                    prop:value=move || query.get()
                    on:input=move |event| {
                        position.set(0);
                        query.set(event_target_value(&event));
                    }
                />
                <span class="find-status" role="status">{status}</span>
                <button type="button" class="button button-quiet" title="Previous match (Shift+Enter)" on:click=move |_| step(false)>"Previous"</button>
                <button type="button" class="button button-quiet" title="Next match (Enter)" on:click=move |_| step(true)>"Next"</button>
                <button type="button" class="button button-quiet" on:click=move |_| open.set(false)>"Close"</button>
            </div>
        </Show>
    }
}
