use leptos::{prelude::*, task::spawn_local};

use crate::ipc;

#[component]
#[allow(clippy::too_many_lines)]
pub fn RewindPanel(
    session: RwSignal<Option<String>>,
    open: RwSignal<bool>,
    on_done: Callback<(ipc::RewindOutcome, &'static str)>,
) -> impl IntoView {
    let points = RwSignal::new(Vec::<ipc::RewindPoint>::new());
    let selected = RwSignal::new(None::<usize>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        selected.set(None);
        error.set(None);
        let Some(id) = session.get_untracked() else {
            return;
        };
        spawn_local(async move {
            match ipc::rewind_list(&id).await {
                Ok(list) => points.set(list),
                Err(failure) => error.set(Some(failure.message)),
            }
        });
    });
    let newest = move || {
        let mut list = points.get();
        list.reverse();
        list
    };
    let later_files = move |index: usize| {
        points.with(|list| {
            list.iter()
                .filter(|point| point.index >= index)
                .map(|point| point.files)
                .sum::<usize>()
        })
    };
    let apply = move |mode: &'static str| {
        let (Some(id), Some(index)) = (session.get_untracked(), selected.get_untracked()) else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let result = ipc::rewind_apply(&id, index, mode).await;
            busy.set(false);
            match result {
                Ok(outcome) => {
                    open.set(false);
                    on_done.run((outcome, mode));
                }
                Err(failure) => error.set(Some(failure.message)),
            }
        });
    };
    view! {
        <Show when=move || open.get()>
            <section class="rewind-panel" role="dialog" aria-label="Rewind this conversation">
                <h2 class="screen-title">"Rewind"</h2>
                <p class="settings-note">
                    "Choose the message to go back to. Changes made by shell commands and by you are not undone."
                </p>
                <Show when=move || error.get().is_some()>
                    <p class="composer-error" role="alert">{move || error.get().unwrap_or_default()}</p>
                </Show>
                <Show
                    when=move || !points.with(Vec::is_empty)
                    fallback=|| view! { <p class="settings-note">"There are no earlier messages to go back to."</p> }
                >
                    <ul class="rewind-list">
                        <For each=newest key=|point| point.index let:point>
                            {
                                let index = point.index;
                                let label = point.prompt.clone();
                                let files = point.files;
                                view! {
                                    <li>
                                        <button
                                            type="button"
                                            class="rewind-point"
                                            aria-pressed=move || (selected.get() == Some(index)).to_string()
                                            on:click=move |_| selected.set(Some(index))
                                        >
                                            <span class="rewind-prompt">{label}</span>
                                            <span class="rewind-files">
                                                {if files == 0 {
                                                    "no file changes".to_owned()
                                                } else if files == 1 {
                                                    "1 file changed".to_owned()
                                                } else {
                                                    format!("{files} files changed")
                                                }}
                                            </span>
                                        </button>
                                    </li>
                                }
                            }
                        </For>
                    </ul>
                </Show>
                <div class="rewind-actions">
                    <button
                        type="button"
                        class="button button-primary"
                        disabled=move || selected.get().is_none() || busy.get()
                        on:click=move |_| apply("both")
                    >
                        "Rewind conversation and files"
                    </button>
                    <button
                        type="button"
                        class="button"
                        disabled=move || selected.get().is_none() || busy.get()
                        on:click=move |_| apply("conversation")
                    >
                        "Rewind conversation only"
                    </button>
                    <button
                        type="button"
                        class="button"
                        disabled=move || {
                            busy.get() || selected.get().is_none_or(|index| later_files(index) == 0)
                        }
                        on:click=move |_| apply("code")
                    >
                        "Restore files only"
                    </button>
                    <button type="button" class="button button-quiet" on:click=move |_| open.set(false)>
                        "Cancel"
                    </button>
                </div>
            </section>
        </Show>
    }
}
