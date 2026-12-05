use leptos::{ev, html, prelude::*, task::spawn_local};

use crate::{
    components::{announcer::Announcements, conversation::Entry},
    ipc,
    logic::{
        announcer::Urgency,
        subagents::{Agent, arrange, count_change, count_label, running_count},
    },
};

pub fn collect(entries: &[Entry]) -> Vec<Agent> {
    arrange(
        entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Assistant { state, .. } => Some(state.with(|current| {
                    current
                        .view
                        .all_subagents()
                        .map(Agent::from_view)
                        .collect::<Vec<_>>()
                })),
                Entry::User { .. } | Entry::Notice { .. } => None,
            })
            .flatten()
            .collect(),
    )
}

#[component]
pub fn SubagentsMenu(
    agents: Memo<Vec<Agent>>,
    session: RwSignal<Option<String>>,
    open: RwSignal<bool>,
    announcements: Announcements,
) -> impl IntoView {
    let trigger = NodeRef::<html::Button>::new();
    let close_button = NodeRef::<html::Button>::new();
    Effect::new(move |previous: Option<(Option<String>, usize)>| {
        let current = session.get();
        let running = agents.with(|list| running_count(list));
        if let Some((previous_session, previous_running)) = previous
            && previous_session == current
            && let Some(text) =
                agents.with_untracked(|list| count_change(previous_running, running, list))
        {
            announcements.say(text, Urgency::Lifecycle);
        }
        (current, running)
    });
    Effect::new(move |was_open: Option<bool>| {
        let now = open.get();
        if now {
            if let Some(button) = close_button.get() {
                let _ = button.focus();
            }
        } else if was_open == Some(true)
            && let Some(button) = trigger.get_untracked()
        {
            let _ = button.focus();
        }
        now
    });
    let on_keydown = move |event: ev::KeyboardEvent| {
        if event.key() == "Escape" {
            event.prevent_default();
            event.stop_propagation();
            open.set(false);
        }
    };
    view! {
        <div class="subagents-menu">
            <button
                type="button"
                class="button subagents-trigger"
                node_ref=trigger
                aria-haspopup="dialog"
                aria-expanded=move || open.get().to_string()
                aria-keyshortcuts="Control+Shift+A"
                title="Subagents (Ctrl+Shift+A)"
                on:click=move |_| open.update(|value| *value = !*value)
            >
                <span>{move || agents.with(|list| count_label(list))}</span>
            </button>
            <Show when=move || open.get()>
                <div class="subagents-backdrop" on:click=move |_| open.set(false)></div>
                <div
                    class="subagents-popover"
                    role="dialog"
                    aria-label="Subagents"
                    on:keydown=on_keydown
                >
                    <div class="subagents-popover-header">
                        <h2 class="subagents-popover-title">"Subagents"</h2>
                        <button
                            type="button"
                            class="button button-quiet"
                            node_ref=close_button
                            on:click=move |_| open.set(false)
                        >
                            "Close"
                        </button>
                    </div>
                    <Show
                        when=move || agents.with(|list| !list.is_empty())
                        fallback=|| {
                            view! {
                                <p class="subagents-empty">
                                    "No subagents have run in this session yet."
                                </p>
                            }
                        }
                    >
                        <ul class="subagent-cards">
                            <For
                                each=move || agents.get()
                                key=|agent| agent.run_id.clone()
                                let:agent
                            >
                                <AgentCard agents=agents session=session run_id=agent.run_id />
                            </For>
                        </ul>
                    </Show>
                </div>
            </Show>
        </div>
    }
}

#[component]
fn AgentCard(
    agents: Memo<Vec<Agent>>,
    session: RwSignal<Option<String>>,
    run_id: String,
) -> impl IntoView {
    let id = StoredValue::new(run_id);
    let read = move |pick: fn(&Agent) -> String| {
        agents.with(|list| {
            list.iter()
                .find(|agent| id.with_value(|id| agent.run_id == *id))
                .map_or_default(pick)
        })
    };
    let stopping = RwSignal::new(false);
    let running = move || {
        agents.with(|list| {
            list.iter()
                .any(|agent| id.with_value(|id| agent.run_id == *id) && agent.running())
        })
    };
    let stop = move |_| {
        stopping.set(true);
        let run = id.get_value();
        let session_id = session.get_untracked();
        spawn_local(async move {
            let stopped = match session_id {
                Some(session_id) => ipc::task_stop(&session_id, &run).await.unwrap_or(false),
                None => false,
            };
            if !stopped {
                stopping.set(false);
            }
        });
    };
    let files = move || {
        agents.with(|list| {
            list.iter()
                .find(|agent| id.with_value(|id| agent.run_id == *id))
                .map_or_default(|agent| agent.files.clone())
        })
    };
    view! {
        <li class="subagent-card">
            <div class="subagent-card-head">
                <span class="subagent-role">{move || read(|agent| agent.role.clone())}</span>
                <span
                    class="subagent-status"
                    data-status=move || read(|agent| agent.status.slug().to_owned())
                >
                    {move || read(|agent| agent.status.label())}
                </span>
            </div>
            <p class="subagent-meta">
                {move || {
                    read(|agent| agent.model_label().unwrap_or_else(|| "Starting".to_owned()))
                }}
            </p>
            <Show when=move || !read(|agent| agent.task.clone()).is_empty()>
                <details class="subagent-detail">
                    <summary>"Task"</summary>
                    <p class="subagent-task">{move || read(|agent| agent.task.clone())}</p>
                </details>
            </Show>
            <details class="subagent-detail">
                <summary>{move || read(Agent::files_label)}</summary>
                <ul class="subagent-files">
                    <For each=files key=|path| path.clone() let:path>
                        <li>{path}</li>
                    </For>
                </ul>
            </details>
            <Show when=running>
                <button
                    type="button"
                    class="button button-quiet subagent-stop"
                    aria-label=move || format!("Stop {} agent", read(|agent| agent.role.clone()))
                    prop:disabled=move || stopping.get()
                    on:click=stop
                >
                    {move || if stopping.get() { "Stopping" } else { "Stop" }}
                </button>
            </Show>
        </li>
    }
}
