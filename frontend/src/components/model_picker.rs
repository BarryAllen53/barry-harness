use leptos::{ev, html, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, ScrollIntoViewOptions, ScrollLogicalPosition};

use crate::{
    components::icon::{Icon, IconName},
    ipc,
};

const FOCUSABLE: &str = "button:not([tabindex='-1']), input";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ProviderTab {
    id: String,
    name: String,
}

fn builtin_provider_name(provider: &str) -> String {
    match provider {
        "anthropic" => "Anthropic".to_owned(),
        "openai" => "OpenAI".to_owned(),
        "gemini" => "Google".to_owned(),
        "antigravity" => "Antigravity".to_owned(),
        other => other.to_owned(),
    }
}

fn provider_label(model: &ipc::ModelInfo) -> String {
    if model.provider_name.is_empty() {
        builtin_provider_name(&model.provider)
    } else {
        model.provider_name.clone()
    }
}

fn context_label(context: u32) -> String {
    if context >= 1_000_000 {
        format!("{:.1}M ctx", f64::from(context) / 1_000_000.0)
    } else if context >= 1_000 {
        format!("{}k ctx", context / 1_000)
    } else {
        format!("{context} ctx")
    }
}

fn provider_tabs(models: &[ipc::ModelInfo], selected: &str) -> Vec<ProviderTab> {
    let mut tabs: Vec<ProviderTab> = Vec::new();
    for model in models {
        if tabs.iter().all(|tab| tab.id != model.provider) {
            tabs.push(ProviderTab {
                id: model.provider.clone(),
                name: provider_label(model),
            });
        }
    }
    if let Some(index) = tabs.iter().position(|tab| tab.id == selected) {
        let chosen = tabs.remove(index);
        tabs.insert(0, chosen);
    }
    tabs
}

fn matches_query(model: &ipc::ModelInfo, query: &str) -> bool {
    query.is_empty()
        || [&model.label, &model.family, &model.id]
            .into_iter()
            .any(|field| field.to_lowercase().contains(query))
}

fn option_id(index: usize) -> String {
    format!("model-option-{index}")
}

fn tab_id(index: usize) -> String {
    format!("model-tab-{index}")
}

fn element_by_id(id: &str) -> Option<Element> {
    document().get_element_by_id(id)
}

fn scroll_option_into_view(index: usize) {
    if let Some(option) = element_by_id(&option_id(index)) {
        let options = ScrollIntoViewOptions::new();
        options.set_block(ScrollLogicalPosition::Nearest);
        option.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

fn focus_element(id: &str) {
    if let Some(element) = element_by_id(id).and_then(|found| found.dyn_into::<HtmlElement>().ok())
    {
        let _ = element.focus();
    }
}

fn keep_focus_inside(event: &ev::KeyboardEvent, dialog: NodeRef<html::Div>) {
    let Some(root) = dialog.get_untracked() else {
        return;
    };
    let Ok(nodes) = root.query_selector_all(FOCUSABLE) else {
        return;
    };
    let focusable: Vec<HtmlElement> = (0..nodes.length())
        .filter_map(|index| nodes.item(index))
        .filter_map(|node| node.dyn_into().ok())
        .collect();
    let (Some(first), Some(last)) = (focusable.first(), focusable.last()) else {
        return;
    };
    let current = document().active_element();
    let is = |candidate: &HtmlElement| {
        let candidate: &Element = candidate.as_ref();
        current.as_ref() == Some(candidate)
    };
    if event.shift_key() && is(first) {
        event.prevent_default();
        let _ = last.focus();
    } else if !event.shift_key() && is(last) {
        event.prevent_default();
        let _ = first.focus();
    }
}

fn trigger_label(
    models: RwSignal<Vec<ipc::ModelInfo>>,
    current: Memo<Option<(String, String)>>,
) -> Memo<String> {
    Memo::new(move |_| {
        let Some((provider, model)) = current.get() else {
            return "Loading".to_owned();
        };
        models.with(|list| {
            list.iter()
                .find(|known| known.provider == provider && known.id == model)
                .map_or_else(
                    || {
                        if list.is_empty() {
                            "Connect a provider in Settings".to_owned()
                        } else {
                            format!("{} \u{b7} {model}", builtin_provider_name(&provider))
                        }
                    },
                    |known| format!("{} \u{b7} {}", provider_label(known), known.label),
                )
        })
    })
}

#[derive(Clone, Copy)]
struct Picker {
    tab: RwSignal<String>,
    family: RwSignal<String>,
    query: RwSignal<String>,
    active: RwSignal<usize>,
    list: NodeRef<html::Ul>,
    tabs: Memo<Vec<ProviderTab>>,
    families: Memo<Vec<String>>,
    visible: Memo<Vec<ipc::ModelInfo>>,
}

impl Picker {
    fn new(models: RwSignal<Vec<ipc::ModelInfo>>, current: Memo<Option<(String, String)>>) -> Self {
        let tab = RwSignal::new(String::new());
        let family = RwSignal::new(String::new());
        let query = RwSignal::new(String::new());
        Self {
            tab,
            family,
            query,
            active: RwSignal::new(0),
            list: NodeRef::new(),
            tabs: Memo::new(move |_| {
                let selected =
                    current.with(|chosen| chosen.as_ref().map(|(provider, _)| provider.clone()));
                models.with(|list| provider_tabs(list, selected.as_deref().unwrap_or_default()))
            }),
            families: Memo::new(move |_| {
                let provider = tab.get();
                models.with(|list| {
                    let mut families: Vec<String> = Vec::new();
                    for model in list.iter().filter(|model| model.provider == provider) {
                        if !model.family.is_empty() && !families.contains(&model.family) {
                            families.push(model.family.clone());
                        }
                    }
                    families
                })
            }),
            visible: Memo::new(move |_| {
                let provider = tab.get();
                let family = family.get();
                let query = query.get().trim().to_lowercase();
                models.with(|list| {
                    list.iter()
                        .filter(|model| {
                            model.provider == provider
                                && (family.is_empty() || model.family == family)
                                && matches_query(model, &query)
                        })
                        .cloned()
                        .collect()
                })
            }),
        }
    }

    fn reset_view(self) {
        self.active.set(0);
        if let Some(list) = self.list.get_untracked() {
            list.set_scroll_top(0);
        }
    }

    fn show_tab(self, id: String) {
        self.tab.set(id);
        self.family.set(String::new());
        self.reset_view();
    }

    fn move_active(self, step: isize) {
        let count = self.visible.with_untracked(Vec::len);
        if count == 0 {
            return;
        }
        let last = count.saturating_sub(1).cast_signed();
        let next = (self.active.get_untracked().cast_signed() + step).clamp(0, last);
        self.active.set(next.cast_unsigned());
    }
}

#[component]
fn ProviderTabs(picker: Picker) -> impl IntoView {
    let on_keydown = move |event: ev::KeyboardEvent| {
        let tabs = picker.tabs.get_untracked();
        let current = tabs
            .iter()
            .position(|tab| picker.tab.with_untracked(|id| *id == tab.id))
            .unwrap_or(0);
        let last = tabs.len().saturating_sub(1);
        let next = match event.key().as_str() {
            "ArrowRight" => (current + 1).min(last),
            "ArrowLeft" => current.saturating_sub(1),
            "Home" => 0,
            "End" => last,
            _ => return,
        };
        event.prevent_default();
        if let Some(tab) = tabs.get(next) {
            picker.show_tab(tab.id.clone());
            focus_element(&tab_id(next));
        }
    };
    view! {
        <div class="model-tabs" role="tablist" aria-label="Providers" on:keydown=on_keydown>
            <For
                each=move || picker.tabs.get().into_iter().enumerate()
                key=|(_, tab)| tab.clone()
                children=move |(index, tab)| {
                    let id = tab.id.clone();
                    let selected = Memo::new({
                        let id = id.clone();
                        move |_| picker.tab.with(|current| *current == id)
                    });
                    view! {
                        <button
                            type="button"
                            role="tab"
                            id=tab_id(index)
                            class="model-tab"
                            aria-selected=move || if selected.get() { "true" } else { "false" }
                            aria-controls="model-panel"
                            tabindex=move || if selected.get() { "0" } else { "-1" }
                            on:click=move |_| picker.show_tab(id.clone())
                        >
                            {tab.name}
                        </button>
                    }
                }
            />
        </div>
    }
}

#[component]
fn FamilyChips(picker: Picker) -> impl IntoView {
    let chip = move |value: String, label: String| {
        let pressed = Memo::new({
            let value = value.clone();
            move |_| picker.family.with(|current| *current == value)
        });
        let value = value.clone();
        view! {
            <button
                type="button"
                class="model-chip"
                aria-pressed=move || if pressed.get() { "true" } else { "false" }
                on:click=move |_| {
                    picker.family.set(value.clone());
                    picker.reset_view();
                }
            >
                {label}
            </button>
        }
    };
    view! {
        <Show when=move || picker.families.with(|families| families.len() > 1)>
            <div class="model-chips" role="group" aria-label="Model family">
                {chip(String::new(), "All".to_owned())}
                {move || {
                    picker
                        .families
                        .get()
                        .into_iter()
                        .map(|family| chip(family.clone(), family))
                        .collect_view()
                }}
            </div>
        </Show>
    }
}

#[component]
fn ModelRows(
    picker: Picker,
    current: Memo<Option<(String, String)>>,
    on_choose: Callback<(String, String)>,
) -> impl IntoView {
    view! {
        <ul
            class="model-list"
            id="model-listbox"
            role="listbox"
            aria-label="Models"
            node_ref=picker.list
        >
            <For
                each=move || picker.visible.get().into_iter().enumerate()
                key=|(index, model)| (*index, model.provider.clone(), model.id.clone())
                children=move |(index, model)| {
                    let chosen = (model.provider.clone(), model.id.clone());
                    let picked = chosen.clone();
                    let is_current = Memo::new(move |_| {
                        current.with(|selected| selected.as_ref() == Some(&chosen))
                    });
                    view! {
                        <li
                            id=option_id(index)
                            class="model-row"
                            class:is-active=move || picker.active.get() == index
                            role="option"
                            aria-selected=move || if is_current.get() { "true" } else { "false" }
                            on:mousedown=move |event| event.prevent_default()
                            on:click=move |_| on_choose.run(picked.clone())
                        >
                            <span class="model-row-check" aria-hidden="true">
                                {move || if is_current.get() { "\u{2713}" } else { "" }}
                            </span>
                            <span class="model-row-main">
                                <span class="model-row-name">{model.label}</span>
                                {(!model.family.is_empty())
                                    .then(|| view! { <span class="model-badge">{model.family}</span> })}
                                {model
                                    .free
                                    .then(|| view! { <span class="model-badge model-badge-free">"Free"</span> })}
                            </span>
                            <span class="model-row-context">
                                {model.context_window.map(context_label)}
                            </span>
                        </li>
                    }
                }
            />
        </ul>
    }
}

#[component]
fn ModelSearch(
    picker: Picker,
    search: NodeRef<html::Input>,
    on_choose: Callback<(String, String)>,
) -> impl IntoView {
    let on_keydown = move |event: ev::KeyboardEvent| {
        if event.key() != "Enter" || event.is_composing() {
            return;
        }
        event.prevent_default();
        let chosen = picker.visible.with_untracked(|list| {
            list.get(picker.active.get_untracked())
                .map(|model| (model.provider.clone(), model.id.clone()))
        });
        if let Some(chosen) = chosen {
            on_choose.run(chosen);
        }
    };
    let active_option = move || {
        picker
            .visible
            .with(|list| (!list.is_empty()).then(|| option_id(picker.active.get())))
    };
    view! {
        <input
            type="search"
            class="model-search"
            node_ref=search
            role="combobox"
            aria-label="Search models"
            aria-expanded="true"
            aria-controls="model-listbox"
            aria-autocomplete="list"
            aria-activedescendant=active_option
            autocomplete="off"
            spellcheck="false"
            placeholder="Search by name, family or id"
            prop:value=move || picker.query.get()
            on:input=move |event| {
                picker.query.set(event_target_value(&event));
                picker.reset_view();
            }
            on:keydown=on_keydown
        />
    }
}

#[component]
fn ModelDialog(
    picker: Picker,
    models: RwSignal<Vec<ipc::ModelInfo>>,
    current: Memo<Option<(String, String)>>,
    dialog: NodeRef<html::Div>,
    search: NodeRef<html::Input>,
    on_choose: Callback<(String, String)>,
    on_close: Callback<()>,
    on_open_settings: Callback<()>,
) -> impl IntoView {
    let on_keydown = move |event: ev::KeyboardEvent| match event.key().as_str() {
        "Escape" => {
            event.prevent_default();
            event.stop_propagation();
            on_close.run(());
        }
        "ArrowDown" => {
            event.prevent_default();
            picker.move_active(1);
        }
        "ArrowUp" => {
            event.prevent_default();
            picker.move_active(-1);
        }
        "Tab" => keep_focus_inside(&event, dialog),
        _ => {}
    };
    let panel_label = move || {
        picker.tabs.with(|tabs| {
            tabs.iter()
                .position(|known| picker.tab.with(|current| *current == known.id))
                .map(tab_id)
        })
    };
    let status = move || {
        let count = picker.visible.with(Vec::len);
        if count == 1 {
            "1 model".to_owned()
        } else {
            format!("{count} models")
        }
    };
    view! {
        <div
            class="model-popover"
            role="dialog"
            aria-label="Choose a model"
            node_ref=dialog
            on:keydown=on_keydown
        >
            <div class="model-popover-header">
                <h2 class="model-popover-title">"Choose a model"</h2>
                <button type="button" class="model-close" on:click=move |_| on_close.run(())>
                    "Close"
                </button>
            </div>
            <Show
                when=move || models.with(|list| !list.is_empty())
                fallback=move || {
                    view! {
                        <div class="model-empty">
                            <p>"Connect a provider in Settings"</p>
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| on_open_settings.run(())
                            >
                                "Open Settings"
                            </button>
                        </div>
                    }
                }
            >
                <ProviderTabs picker=picker />
                <ModelSearch picker=picker search=search on_choose=on_choose />
                <FamilyChips picker=picker />
                <div class="model-panel" id="model-panel" role="tabpanel" aria-labelledby=panel_label>
                    <ModelRows picker=picker current=current on_choose=on_choose />
                    <Show when=move || picker.visible.with(Vec::is_empty)>
                        <p class="model-empty-filter">"No models match"</p>
                    </Show>
                </div>
                <p class="visually-hidden" role="status">
                    {status}
                </p>
            </Show>
        </div>
    }
}

#[component]
pub fn ModelPicker(
    settings: RwSignal<Option<ipc::Settings>>,
    models: RwSignal<Vec<ipc::ModelInfo>>,
    on_select: Callback<(String, String)>,
    on_open_settings: Callback<()>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let trigger = NodeRef::<html::Button>::new();
    let dialog = NodeRef::<html::Div>::new();
    let search = NodeRef::<html::Input>::new();
    let current = Memo::new(move |_| {
        settings.with(|loaded| {
            loaded
                .as_ref()
                .map(|loaded| (loaded.provider.clone(), loaded.model.clone()))
        })
    });
    let picker = Picker::new(models, current);
    let trigger_label = trigger_label(models, current);
    let close = move || {
        open.set(false);
        if let Some(button) = trigger.get_untracked() {
            let _ = button.focus();
        }
    };
    let open_picker = move |_| {
        let (provider, model) = current.get_untracked().unwrap_or_default();
        let target = picker.tabs.with_untracked(|tabs| {
            tabs.iter()
                .find(|known| known.id == provider)
                .or_else(|| tabs.first())
                .map_or_else(String::new, |known| known.id.clone())
        });
        picker.tab.set(target);
        picker.family.set(String::new());
        picker.query.set(String::new());
        let index = picker.visible.with_untracked(|list| {
            list.iter()
                .position(|known| known.provider == provider && known.id == model)
                .unwrap_or(0)
        });
        picker.active.set(index);
        open.set(true);
        spawn_local(async move {
            if let Ok(list) = ipc::models_list().await {
                models.set(list);
            }
        });
    };
    let choose = Callback::new(move |chosen: (String, String)| {
        on_select.run(chosen);
        close();
    });
    Effect::new(move |_| {
        if open.get()
            && let Some(input) = search.get()
        {
            let _ = input.focus();
        }
    });
    Effect::new(move |_| {
        let index = picker.active.get();
        if open.get() {
            scroll_option_into_view(index);
        }
    });
    view! {
        <div class="toolbar-field model-picker">
            <span id="model-picker-label">"Model"</span>
            <button
                type="button"
                class="model-trigger"
                node_ref=trigger
                aria-haspopup="dialog"
                aria-expanded=move || if open.get() { "true" } else { "false" }
                aria-labelledby="model-picker-label model-picker-value"
                disabled=move || current.with(Option::is_none)
                on:click=open_picker
            >
                <span id="model-picker-value" class="model-trigger-value">
                    {move || trigger_label.get()}
                </span>
                <Icon name=IconName::ChevronDown />
            </button>
            <Show when=move || open.get()>
                <div class="model-backdrop" on:click=move |_| close()></div>
                <ModelDialog
                    picker=picker
                    models=models
                    current=current
                    dialog=dialog
                    search=search
                    on_choose=choose
                    on_close=Callback::new(move |()| close())
                    on_open_settings=Callback::new(move |()| {
                        open.set(false);
                        on_open_settings.run(());
                    })
                />
            </Show>
        </div>
    }
}
