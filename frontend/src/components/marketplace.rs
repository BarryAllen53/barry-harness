use leptos::{html::Button, prelude::*, task::spawn_local};

use crate::ipc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Skills,
    Plugins,
    Mcps,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Skills => "Skills",
            Self::Plugins => "Plugins",
            Self::Mcps => "MCP servers",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Official,
    Available,
    User,
}

const TABS: [Tab; 3] = [Tab::Available, Tab::Official, Tab::User];

fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Official => "Official and recommended",
        Tab::Available => "Installed",
        Tab::User => "Yours",
    }
}

fn tab_id(tab: Tab) -> &'static str {
    match tab {
        Tab::Official => "official",
        Tab::Available => "available",
        Tab::User => "user",
    }
}

fn tab_strip(tab: RwSignal<Tab>) -> impl IntoView {
    let buttons = [
        NodeRef::<Button>::new(),
        NodeRef::<Button>::new(),
        NodeRef::<Button>::new(),
    ];
    view! {
        <div
            class="settings-tabs"
            role="tablist"
            aria-label="Sections"
            on:keydown=move |event: leptos::ev::KeyboardEvent| {
                let current = tab.get_untracked();
                let index = TABS.iter().position(|value| *value == current).unwrap_or(0);
                let next = match event.key().as_str() {
                    "ArrowRight" => (index + 1) % TABS.len(),
                    "ArrowLeft" => (index + TABS.len() - 1) % TABS.len(),
                    "Home" => 0,
                    "End" => TABS.len() - 1,
                    _ => return,
                };
                event.prevent_default();
                tab.set(TABS[next]);
                if let Some(element) = buttons[next].get() {
                    let _ = element.focus();
                }
            }
        >
            {TABS
                .into_iter()
                .enumerate()
                .map(|(index, value)| {
                    view! {
                        <button
                            type="button"
                            class="button button-quiet"
                            role="tab"
                            id=format!("catalog-tab-{}", tab_id(value))
                            aria-controls=format!("catalog-panel-{}", tab_id(value))
                            aria-selected=move || (tab.get() == value).to_string()
                            tabindex=move || if tab.get() == value { "0" } else { "-1" }
                            node_ref=buttons[index]
                            on:click=move |_| tab.set(value)
                        >
                            {tab_label(value)}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

fn load_inventory(
    kind: Kind,
    project: Memo<Option<String>>,
    revision: RwSignal<u64>,
    extensions: RwSignal<Option<ipc::ExtensionsView>>,
    load_error: RwSignal<Option<String>>,
    catalog: RwSignal<Option<Vec<ipc::CatalogView>>>,
    catalog_error: RwSignal<Option<String>>,
) {
    Effect::new(move |_| {
        let path = project.get();
        let ticket = revision.get();
        extensions.set(None);
        load_error.set(None);
        spawn_local(async move {
            let result = ipc::extensions_get(path.as_deref()).await;
            if revision.try_get_untracked() == Some(ticket)
                && project.try_get_untracked() == Some(path)
            {
                match result {
                    Ok(view) => extensions.set(Some(view)),
                    Err(error) => load_error.set(Some(error.message)),
                }
            }
        });
    });
    Effect::new(move |_| {
        if kind != Kind::Skills {
            return;
        }
        let ticket = revision.get();
        catalog_error.set(None);
        catalog.set(None);
        spawn_local(async move {
            let result = ipc::catalog_list().await;
            if revision.try_get_untracked() == Some(ticket) {
                match result {
                    Ok(items) => catalog.set(Some(items)),
                    Err(error) => catalog_error.set(Some(error.message)),
                }
            }
        });
    });
}

#[component]
pub fn CatalogScreen(kind: Kind, settings: RwSignal<Option<ipc::Settings>>) -> impl IntoView {
    let tab = RwSignal::new(Tab::Available);
    let extensions = RwSignal::new(None::<ipc::ExtensionsView>);
    let catalog = RwSignal::new(None::<Vec<ipc::CatalogView>>);
    let message = RwSignal::new(None::<String>);
    let busy = RwSignal::new(None::<String>);
    let load_error = RwSignal::new(None::<String>);
    let catalog_error = RwSignal::new(None::<String>);
    let project = Memo::new(move |_| {
        settings.with(|value| value.as_ref().and_then(ipc::Settings::extension_project))
    });
    let revision = RwSignal::new(0_u64);
    let refresh = move || {
        revision.try_update(|value| *value += 1);
    };
    load_inventory(
        kind,
        project,
        revision,
        extensions,
        load_error,
        catalog,
        catalog_error,
    );
    StoredValue::new_local(ipc::listen_extensions_changed(refresh));

    let run = move |id: String, install: bool| {
        spawn_local(async move {
            busy.try_set(Some(id.clone()));
            let outcome = if install {
                ipc::catalog_install(&id).await
            } else {
                ipc::catalog_remove(&id).await
            };
            match outcome {
                Ok(entry) => {
                    let verb = if install {
                        "is installed."
                    } else {
                        "was removed."
                    };
                    message.try_set(Some(format!("{} {verb}", entry.name)));
                }
                Err(error) => {
                    message.try_set(Some(error.message));
                    refresh();
                }
            }
            busy.try_set(None);
        });
    };
    let install = Callback::new(move |id: String| run(id, true));
    let remove = Callback::new(move |id: String| run(id, false));

    view! {
        <section class="settings" aria-label=move || kind.title()>
            <div class="settings-header">
                <h1 class="chat-title" tabindex="-1">{kind.title()}</h1>
                <button type="button" class="button" on:click=move |_| refresh()>
                    <span>"Reload"</span>
                </button>
            </div>
            {tab_strip(tab)}
            <div class="settings-body">
                {TABS.into_iter().map(move |panel| view! {
                    <div role="tabpanel" id=format!("catalog-panel-{}", tab_id(panel))
                        aria-labelledby=format!("catalog-tab-{}", tab_id(panel)) hidden=move || tab.get() != panel>
                        {move || (tab.get() == panel).then(|| view! {
                            <fieldset class="settings-group">
                                <legend>{tab_label(panel)}</legend>
                                {move || match (extensions.get(), load_error.get()) {
                                    (Some(data), _) => inventory(kind, panel, &data).into_any(),
                                    (_, Some(error)) => view! { <p class="settings-message" role="alert">{error}</p> }.into_any(),
                                    _ => view! { <p class="settings-note" role="status">"Loading installed items…"</p> }.into_any(),
                                }}
                            </fieldset>
                            {(panel == Tab::Official && kind == Kind::Skills).then(|| view! {
                                <OfficialPanel catalog=catalog error=catalog_error busy=busy install=install remove=remove />
                            })}
                        })}
                    </div>
                }).collect_view()}
                <div class="settings-actions">
                    {move || {
                        message
                            .get()
                            .map(|text| view! { <p class="settings-message" role="status">{text}</p> })
                    }}
                    {move || {
                        busy
                            .get()
                            .map(|id| view! { <p class="settings-note">{format!("Working on {id}")}</p> })
                    }}
                </div>
            </div>
        </section>
    }
}

#[component]
fn OfficialPanel(
    catalog: RwSignal<Option<Vec<ipc::CatalogView>>>,
    error: RwSignal<Option<String>>,
    busy: RwSignal<Option<String>>,
    install: Callback<String>,
    remove: Callback<String>,
) -> impl IntoView {
    view! {
            <fieldset class="settings-group">
                <legend>"Recommended skill packs"</legend>
                <p class="settings-note">
                    "Installation needs an internet connection and may run the selected project's installer."
                </p>
                {move || {
                    if let Some(text) = error.get() {
                        return view! { <p class="settings-message" role="alert">{text}</p> }.into_any();
                    }
                    let Some(entries) = catalog.get() else {
                        return view! { <p role="status">"Loading skill packs…"</p> }.into_any();
                    };
                    entries
                        .into_iter()
                        .filter(|entry| entry.kind == "skill").map(|entry| {
                            let install_id = entry.id.clone();
                            let remove_id = entry.id.clone();
                            let installed = entry.installed;
                            let partial = !installed && !entry.installed_skills.is_empty();
                            let detail = if installed {
                                format!("Installed: {}", entry.installed_skills.join(", "))
                            } else if partial {
                                format!("Partially installed: {}", entry.installed_skills.join(", "))
                            } else {
                                entry.source.clone()
                            };
                            view! {
                                <div class="extension-row">
                                    <div>
                                        <p class="account-name">{entry.name.clone()}</p>
                                        <p class="account-status">{entry.description.clone()}</p>
                                        <p class="settings-note">{detail}</p>
                                    </div>
                                    <div class="account-row">
                                        <button
                                            type="button"
                                            class="button button-primary"
                                            disabled=move || busy.get().is_some()
                                            on:click=move |_| install.run(install_id.clone())
                                        >
                                            {if installed { "Reinstall" } else { "Install" }}
                                        </button>
                                        <button
                                            type="button"
                                            class="button"
                                            disabled=move || (!installed && !partial) || busy.get().is_some()
                                            on:click=move |_| remove.run(remove_id.clone())
                                        >
                                            "Remove"
                                        </button>
                                    </div>
                                </div>
                            }
                        })
                        .collect_view()
                        .into_any()
                }}
            </fieldset>
    }
}

fn included(tab: Tab, official: bool) -> bool {
    match tab {
        Tab::Available => true,
        Tab::Official => official,
        Tab::User => !official,
    }
}

fn inventory_rows(
    kind: Kind,
    tab: Tab,
    data: &ipc::ExtensionsView,
) -> Vec<(String, String, String)> {
    match kind {
        Kind::Skills => data
            .skills
            .iter()
            .filter(|item| included(tab, item.official))
            .map(|item| {
                (
                    item.name.clone(),
                    item.description.clone(),
                    item.source.clone(),
                )
            })
            .collect(),
        Kind::Plugins => data
            .plugins
            .iter()
            .filter(|item| included(tab, item.source == "builtin"))
            .map(|item| {
                let detail = if item.problem.is_some() {
                    "Couldn't load this plugin.".to_owned()
                } else {
                    format!(
                        "{} · {} skills · {} MCP servers",
                        item.source, item.skills, item.servers
                    )
                };
                (item.name.clone(), item.description.clone(), detail)
            })
            .collect(),
        Kind::Mcps => data
            .servers
            .iter()
            .filter(|item| included(tab, item.builtin))
            .map(|item| {
                let source = if item.builtin {
                    "Included with Barry"
                } else {
                    "Added service"
                };
                (
                    item.label(),
                    format!("{source} · {}", item.transport),
                    format!("{} · {} tools", item.state(), item.tools),
                )
            })
            .collect(),
    }
}

fn inventory(kind: Kind, tab: Tab, data: &ipc::ExtensionsView) -> impl IntoView {
    let rows = inventory_rows(kind, tab, data);
    let empty = rows.is_empty().then_some(match tab {
        Tab::User => {
            "No custom items here. The Installed tab includes built-ins and recommended packs."
        }
        Tab::Official => "No included items are installed in this section.",
        Tab::Available => "No items found for this project or computer.",
    });
    view! {
        {empty.map(|text| view! { <p class="settings-note">{text}</p> })}
        {rows.into_iter().map(|(name, description, detail)| view! {
            <div class="extension-row">
                <div>
                    <p class="account-name">{name}</p>
                    <p class="account-status">{description}</p>
                    <p class="settings-note">{detail}</p>
                </div>
            </div>
        }).collect_view()}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_and_official_include_skill_packs_and_browse_before_sync() {
        let data: ipc::ExtensionsView = serde_json::from_value(serde_json::json!({
            "global": "", "instructions": [],
            "skills": [
                {"name":"ponytail","source":"global","description":"","path":"","official":true},
                {"name":"graphify","source":"global","description":"","path":"","official":true}
            ],
            "plugins": [{"name":"browse","version":"","source":"builtin","description":"","skills":0,"instructions":0,"servers":1}],
            "servers": [{"id":"browse","name":"","transport":"stdio","enabled":true,"running":false,"tools":0,"builtin":true}]
        })).unwrap();
        for tab in [TABS[0], Tab::Official] {
            let skills = inventory_rows(Kind::Skills, tab, &data);
            assert_eq!(skills[0].0, "ponytail");
            assert_eq!(skills[1].0, "graphify");
            assert_eq!(inventory_rows(Kind::Plugins, tab, &data)[0].0, "browse");
            let servers = inventory_rows(Kind::Mcps, tab, &data);
            assert_eq!(servers[0].0, "browse");
            assert!(servers[0].2.contains("Not started"));
        }
    }

    #[test]
    fn first_tab_shows_both_builtins_and_custom_entries() {
        for official in [true, false] {
            assert!(included(TABS[0], official));
            assert_eq!(included(Tab::Official, official), official);
            assert_ne!(included(Tab::User, official), official);
        }
    }
}
