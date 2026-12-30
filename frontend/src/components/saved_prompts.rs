use leptos::prelude::*;

use crate::logic::prefs::{SavedPrompt, load_prompts, save_prompts};

#[component]
pub fn SavedPrompts(
    open: RwSignal<bool>,
    draft: RwSignal<String>,
    on_insert: Callback<String>,
) -> impl IntoView {
    let prompts = RwSignal::new(load_prompts());
    let change = move |edit: &dyn Fn(&mut Vec<SavedPrompt>)| {
        prompts.update(|prompts| edit(prompts));
        prompts.with_untracked(|prompts| save_prompts(prompts));
    };
    let save = move |_| {
        if let Some(prompt) = draft.with_untracked(|text| SavedPrompt::new(text)) {
            change(&|prompts| {
                prompts.retain(|known| known.text != prompt.text);
                prompts.insert(0, prompt.clone());
            });
        }
    };
    view! {
        <Show when=move || open.get()>
            <section class="saved-prompts" aria-label="Saved prompts">
                <div class="overlay-head">
                    <h3>"Saved prompts"</h3>
                    <button
                        type="button"
                        class="button button-quiet"
                        disabled=move || draft.with(|text| text.trim().is_empty())
                        on:click=save
                    >
                        "Save this message"
                    </button>
                    <button type="button" class="button button-quiet" on:click=move |_| open.set(false)>"Close"</button>
                </div>
                <Show
                    when=move || !prompts.with(Vec::is_empty)
                    fallback=|| view! { <p class="settings-note">"Write a message you use often, then press Save this message."</p> }
                >
                    <ul>
                        <For each=move || prompts.get() key=|prompt| prompt.text.clone() let:prompt>
                            {
                                let text = StoredValue::new(prompt.text.clone());
                                let name = prompt.name.clone();
                                view! {
                                    <li>
                                        <button
                                            type="button"
                                            class="saved-prompt"
                                            title=prompt.text.clone()
                                            on:click=move |_| {
                                                on_insert.run(text.get_value());
                                                open.set(false);
                                            }
                                        >
                                            {prompt.name.clone()}
                                        </button>
                                        <button
                                            type="button"
                                            class="button button-quiet"
                                            aria-label=format!("Delete saved prompt {name}")
                                            on:click=move |_| change(&|prompts| {
                                                prompts.retain(|known| known.text != text.get_value());
                                            })
                                        >
                                            "Delete"
                                        </button>
                                    </li>
                                }
                            }
                        </For>
                    </ul>
                </Show>
            </section>
        </Show>
    }
}
