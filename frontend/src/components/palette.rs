use std::sync::Arc;

use leptos::{ev, html::Input, prelude::*};

use crate::{components::overlay::Overlay, logic::fuzzy::ranked};

const SHOWN: usize = 14;

#[derive(Clone)]
pub struct Command {
    pub label: String,
    pub hint: String,
    pub run: Arc<dyn Fn() + Send + Sync>,
}

impl Command {
    pub fn new(
        label: impl Into<String>,
        hint: impl Into<String>,
        run: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            hint: hint.into(),
            run: Arc::new(run),
        }
    }
}

#[component]
fn PaletteBody(open: RwSignal<bool>, commands: Callback<(), Vec<Command>>) -> impl IntoView {
    let all = StoredValue::new(commands.run(()));
    let query = RwSignal::new(String::new());
    let selected = RwSignal::new(0_usize);
    let input = NodeRef::<Input>::new();
    let found = Signal::derive(move || {
        let mut list = query.with(|query| {
            ranked(all.get_value(), query, |command: &Command| {
                command.label.as_str()
            })
        });
        list.truncate(SHOWN);
        list
    });
    Effect::new(move |_| {
        if let Some(input) = input.get() {
            let _ = input.focus();
        }
    });
    let choose = move |command: &Command| {
        let run = Arc::clone(&command.run);
        open.set(false);
        request_animation_frame(move || run());
    };
    let on_keydown = move |event: ev::KeyboardEvent| {
        if event.is_composing() {
            return;
        }
        let list = found.get_untracked();
        let Some(last) = list.len().checked_sub(1) else {
            return;
        };
        let now = selected.get_untracked().min(last);
        match event.key().as_str() {
            "ArrowDown" => {
                event.prevent_default();
                selected.set(if now == last { 0 } else { now + 1 });
            }
            "ArrowUp" => {
                event.prevent_default();
                selected.set(now.checked_sub(1).unwrap_or(last));
            }
            "Enter" => {
                event.prevent_default();
                choose(&list[now]);
            }
            _ => {}
        }
    };
    view! {
        <input
            class="input palette-input"
            type="text"
            role="combobox"
            aria-expanded="true"
            aria-controls="palette-options"
            aria-activedescendant=move || format!("palette-option-{}", selected.get())
            placeholder="Type a command or a conversation name"
            aria-label="Type a command or a conversation name"
            node_ref=input
            prop:value=move || query.get()
            on:input=move |event| {
                selected.set(0);
                query.set(event_target_value(&event));
            }
            on:keydown=on_keydown
        />
        <ul class="palette-list" id="palette-options" role="listbox" aria-label="Commands">
            {move || {
                found
                    .get()
                    .into_iter()
                    .enumerate()
                    .map(|(index, command)| {
                        let label = command.label.clone();
                        let hint = command.hint.clone();
                        view! {
                            <li
                                id=format!("palette-option-{index}")
                                class="palette-item"
                                role="option"
                                aria-selected=move || (selected.get() == index).to_string()
                                on:click=move |_| choose(&command)
                            >
                                <span>{label}</span>
                                <span class="palette-hint">{hint}</span>
                            </li>
                        }
                    })
                    .collect_view()
            }}
        </ul>
        {move || found.with(Vec::is_empty).then(|| view! { <p class="settings-note">"Nothing matches."</p> })}
    }
}

#[component]
pub fn Palette(open: RwSignal<bool>, commands: Callback<(), Vec<Command>>) -> impl IntoView {
    view! {
        <Overlay open=open label="Command palette" class="palette">
            <PaletteBody open=open commands=commands />
        </Overlay>
    }
}
