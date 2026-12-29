use leptos::{prelude::*, task::spawn_local};

use crate::{
    components::{
        conversation::AssistantState,
        icon::{Icon, IconName},
    },
    ipc,
    logic::reducer::QuestionCard,
};

#[component]
#[allow(clippy::too_many_lines)]
pub fn QuestionCardView(
    state: Option<RwSignal<AssistantState>>,
    session: RwSignal<Option<String>>,
    card: QuestionCard,
    on_answer: Option<Callback<Vec<Vec<String>>>>,
    on_dismiss: Option<Callback<()>>,
) -> impl IntoView {
    let total = card.questions.len();
    let questions = StoredValue::new(card.questions);
    let call_id = StoredValue::new(card.call_id);
    let index = RwSignal::new(0_usize);
    let answers = RwSignal::new(vec![Vec::<String>::new(); total]);
    let custom = RwSignal::new(vec![String::new(); total]);
    let visited = RwSignal::new(vec![false; total]);
    let sending = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let current = move || {
        questions.with_value(|list| list.get(index.get().min(total.saturating_sub(1))).cloned())
    };
    let is_selected = move |label: String| {
        let at = index.get();
        answers.with(|list| {
            list.get(at)
                .is_some_and(|chosen| chosen.iter().any(|value| value == &label))
        })
    };
    let select = move |label: String| {
        let at = index.get_untracked();
        let multiple = questions.with_value(|list| {
            list.get(at)
                .and_then(|question| question.multiple)
                .unwrap_or(false)
        });
        answers.update(|list| {
            if let Some(chosen) = list.get_mut(at) {
                if multiple {
                    if let Some(position) = chosen.iter().position(|value| value == &label) {
                        chosen.remove(position);
                    } else {
                        chosen.push(label.clone());
                    }
                } else {
                    *chosen = vec![label.clone()];
                }
            }
        });
        if !multiple {
            custom.update(|list| {
                if let Some(value) = list.get_mut(at) {
                    value.clear();
                }
            });
        }
        visited.update(|list| {
            if let Some(value) = list.get_mut(at) {
                *value = true;
            }
        });
        error.set(None);
    };
    let all_visited = move || visited.with(|list| list.iter().all(|value| *value));
    let is_multiple = move || {
        current()
            .and_then(|question| question.multiple)
            .unwrap_or(false)
    };
    let select_all = move || {
        let at = index.get_untracked();
        let labels = questions.with_value(|list| {
            list.get(at).map_or_default(|question| {
                question
                    .options
                    .iter()
                    .map(|option| option.label.clone())
                    .collect::<Vec<_>>()
            })
        });
        answers.update(|list| {
            if let Some(chosen) = list.get_mut(at) {
                *chosen = labels;
            }
        });
        custom.update(|list| {
            if let Some(value) = list.get_mut(at) {
                value.clear();
            }
        });
        visited.update(|list| {
            if let Some(value) = list.get_mut(at) {
                *value = true;
            }
        });
        error.set(None);
    };
    let back = move || {
        let at = index.get_untracked();
        if at > 0 {
            index.set(at - 1);
        }
    };
    let skip = move || {
        let at = index.get_untracked();
        answers.update(|list| {
            if let Some(value) = list.get_mut(at) {
                value.clear();
            }
        });
        custom.update(|list| {
            if let Some(value) = list.get_mut(at) {
                value.clear();
            }
        });
        visited.update(|list| {
            if let Some(value) = list.get_mut(at) {
                *value = true;
            }
        });
        if at + 1 < total {
            index.set(at + 1);
        }
    };
    let answer_at = move |at: usize| -> Vec<String> {
        let mut chosen = answers.with(|list| list.get(at).cloned().unwrap_or_default());
        let typed = custom
            .with(|list| list.get(at).cloned().unwrap_or_default())
            .trim()
            .to_owned();
        if !typed.is_empty() {
            let multiple = questions.with_value(|list| {
                list.get(at)
                    .and_then(|question| question.multiple)
                    .unwrap_or(false)
            });
            if multiple {
                chosen.push(typed);
            } else {
                chosen = vec![typed];
            }
        }
        chosen
    };
    let send = move || {
        if sending.get_untracked() {
            return;
        }
        let payload = (0..total).map(answer_at).collect::<Vec<_>>();
        if let Some(callback) = on_answer {
            callback.run(payload);
            return;
        }
        let Some(session_id) = session.get_untracked() else {
            return;
        };
        let call = call_id.get_value();
        sending.set(true);
        error.set(None);
        spawn_local(async move {
            match ipc::question_answer(&session_id, &call, payload).await {
                Ok(()) => {
                    if let Some(state) = state {
                        state.try_update(|current| current.view.resolve_question(&call));
                    }
                }
                Err(failure) => error.set(Some(failure.message)),
            }
            sending.set(false);
        });
    };
    let advance = move || {
        let at = index.get_untracked();
        visited.update(|list| {
            if let Some(value) = list.get_mut(at) {
                *value = true;
            }
        });
        if at + 1 < total {
            index.set(at + 1);
        } else if all_visited() {
            send();
        }
    };
    let dismiss = move || {
        if sending.get_untracked() {
            return;
        }
        if let Some(callback) = on_dismiss {
            callback.run(());
            return;
        }
        let Some(session_id) = session.get_untracked() else {
            return;
        };
        let call = call_id.get_value();
        sending.set(true);
        spawn_local(async move {
            match ipc::question_dismiss(&session_id, &call).await {
                Ok(()) => {
                    if let Some(state) = state {
                        state.try_update(|current| current.view.resolve_question(&call));
                    }
                }
                Err(failure) => error.set(Some(failure.message)),
            }
            sending.set(false);
        });
    };
    let custom_value =
        move || custom.with(|list| list.get(index.get()).cloned().unwrap_or_default());
    let on_custom = move |event| {
        let value = event_target_value(&event);
        let at = index.get_untracked();
        custom.update(|list| {
            if let Some(value_at) = list.get_mut(at) {
                *value_at = value;
            }
        });
        visited.update(|list| {
            if let Some(value_at) = list.get_mut(at) {
                *value_at = true;
            }
        });
    };
    view! {
        <section class="question-card" role="group" aria-label="Assistant question">
            <header class="question-head">
                <h4>{move || current().map_or_default(|question| question.header)}</h4>
                <span class="question-progress">
                    {move || format!("Question {} of {total}", index.get() + 1)}
                </span>
            </header>
            <p class="question-text" aria-live="polite">
                {move || current().map_or_default(|question| question.question)}
            </p>
            <div class="question-options" role="group" aria-label="Options">
                <Show when=is_multiple>
                    <button
                        type="button"
                        class="button button-quiet question-select-all"
                        on:click=move |_| select_all()
                    >
                        "Select all"
                    </button>
                </Show>
                <For
                    each=move || current().map_or_default(|question| question.options)
                    key=|option| option.label.clone()
                    let:option
                >
                    {
                        let pressed_label = option.label.clone();
                        let click_label = option.label.clone();
                        let shown_label = option.label.clone();
                        let description = option.description.clone();
                        let check_label = option.label.clone();
                        view! {
                            <button
                                type="button"
                                class="question-option"
                                aria-pressed=move || is_selected(pressed_label.clone())
                                on:click=move |_| select(click_label.clone())
                            >
                                <span class="question-option-label">{shown_label}</span>
                                <span class="question-option-description">{description}</span>
                                {move || {
                                    is_selected(check_label.clone())
                                        .then(|| view! { <Icon name=IconName::Check /> })
                                }}
                            </button>
                        }
                    }
                </For>
            </div>
            <label class="question-custom">
                <span>"Your answer"</span>
                <textarea rows="2" prop:value=custom_value on:input=on_custom></textarea>
                <span>"Do not type passwords, keys or card numbers here."</span>
            </label>
            <div class="question-actions">
                <button
                    type="button"
                    class="button button-quiet"
                    prop:disabled=move || index.get() == 0 || sending.get()
                    on:click=move |_| back()
                >
                    "Back"
                </button>
                <button
                    type="button"
                    class="button button-quiet"
                    prop:disabled=move || sending.get()
                    on:click=move |_| skip()
                >
                    "Skip"
                </button>
                <button
                    type="button"
                    class="button button-quiet"
                    prop:disabled=move || sending.get()
                    on:click=move |_| dismiss()
                >
                    "Dismiss"
                </button>
                <button
                    type="button"
                    class="button button-primary"
                    prop:disabled=move || sending.get() || (index.get() + 1 == total && !all_visited())
                    on:click=move |_| advance()
                >
                    {move || if index.get() + 1 == total { "Send" } else { "Next" }}
                </button>
            </div>
            {move || {
                error.get().map(|text| {
                    view! { <p class="composer-error" role="alert">{text}</p> }
                })
            }}
        </section>
    }
}
