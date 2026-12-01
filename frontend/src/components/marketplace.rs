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

    fn catalog_kind(self) -> &'static str {
        match self {
            Self::Plugins => "plugin",
            _ => "skill",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Official,
    Available,
    User,
}

const TABS: [Tab; 3] = [Tab::Official, Tab::Available, Tab::User];

fn tab_label(tab: Tab) -> &'static str {
    match tab {
        Tab::Official => "Official and recommended",
        Tab::Available => "All available",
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

#[component]
pub fn CatalogScreen(kind: Kind, settings: RwSignal<Option<ipc::Settings>>) -> impl IntoView {
    let tab = RwSignal::new(Tab::Official);
    let extensions = RwSignal::new(None::<ipc::ExtensionsView>);
    let catalog = RwSignal::new(Vec::<ipc::CatalogView>::new());
    let message = RwSignal::new(None::<String>);
    let busy = RwSignal::new(None::<String>);

    let project_path = move || {
        let current = settings.get_untracked()?;
        let id = current.active_project?;
        current
            .projects
            .iter()
            .find(|project| project.id == id)
            .map(|project| project.path.clone())
    };
    let refresh = move || {
        let project = project_path();
        spawn_local(async move {
            match ipc::extensions_get(project.as_deref()).await {
                Ok(view) => extensions.set(Some(view)),
                Err(error) => message.set(Some(error.message)),
            }
            match ipc::catalog_list().await {
                Ok(entries) => catalog.set(entries),
                Err(error) => message.set(Some(error.message)),
            }
        });
    };
    Effect::new(move |_| refresh());

    let run = move |id: String, install: bool| {
        spawn_local(async move {
            busy.set(Some(id.clone()));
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
                    message.set(Some(format!("{} {verb}", entry.name)));
                    refresh();
                }
                Err(error) => {
                    message.set(Some(error.message));
                    refresh();
                }
            }
            busy.set(None);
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
                <OfficialPanel kind=kind tab=tab catalog=catalog busy=busy install=install remove=remove />
                <AvailablePanel kind=kind tab=tab extensions=extensions />
                <UserPanel kind=kind tab=tab extensions=extensions />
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
    kind: Kind,
    tab: RwSignal<Tab>,
    catalog: RwSignal<Vec<ipc::CatalogView>>,
    busy: RwSignal<Option<String>>,
    install: Callback<String>,
    remove: Callback<String>,
) -> impl IntoView {
    let entries = move || {
        let wanted = kind.catalog_kind();
        catalog
            .get()
            .into_iter()
            .filter(move |entry| entry.kind == wanted)
            .collect::<Vec<_>>()
    };
    view! {
        <div role="tabpanel" id="catalog-panel-official" aria-labelledby="catalog-tab-official" hidden=move || tab.get() != Tab::Official>
            <fieldset class="settings-group">
                <legend>{move || format!("Recommended {}", kind.title().to_lowercase())}</legend>
                <p class="settings-note">
                    "Installing runs the project's own installer: git for the skill folders, uv for the graphify command line. A network connection is needed."
                </p>
                {move || {
                    if kind != Kind::Skills {
                        return view! { <p class="settings-note">"The built-in entries for this screen are listed under All available, marked built-in."</p> }.into_any();
                    }
                    entries()
                        .into_iter()
                        .map(|entry| {
                            let install_id = entry.id.clone();
                            let remove_id = entry.id.clone();
                            let installed = entry.installed;
                            let detail = if installed {
                                format!("Installed: {}", entry.installed_skills.join(", "))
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
                                            disabled=move || busy.get().is_some()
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
        </div>
    }
}

#[component]
fn AvailablePanel(
    kind: Kind,
    tab: RwSignal<Tab>,
    extensions: RwSignal<Option<ipc::ExtensionsView>>,
) -> impl IntoView {
    view! {
        <div role="tabpanel" id="catalog-panel-available" aria-labelledby="catalog-tab-available" hidden=move || tab.get() != Tab::Available>
            <fieldset class="settings-group">
                <legend>"Everything Barry can see right now"</legend>
                {move || {
                    let Some(view) = extensions.get() else {
                        return view! { <p class="settings-note">"Nothing loaded yet."</p> }.into_any();
                    };
                    match kind {
                        Kind::Skills => view! {
                            <div>
                                {view.skills.iter().map(|skill| {
                                    let note = if skill.official {
                                        format!("official, {}", skill.source)
                                    } else {
                                        skill.source.clone()
                                    };
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{skill.name.clone()}</p>
                                            <p class="settings-note">{note}</p>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                        Kind::Plugins => view! {
                            <div>
                                {view.plugins.iter().map(|plugin| {
                                    let note = format!("{} skills, {} servers, {}", plugin.skills, plugin.servers, plugin.source);
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{plugin.name.clone()}</p>
                                            <p class="settings-note">{note}</p>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                        Kind::Mcps => view! {
                            <div>
                                {view.servers.iter().map(|server| {
                                    let note = if server.builtin { "built-in".to_owned() } else { server.transport.clone() };
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{server.label()}</p>
                                            <p class="settings-note">{note}</p>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                    }
                }}
            </fieldset>
        </div>
    }
}

#[component]
fn UserPanel(
    kind: Kind,
    tab: RwSignal<Tab>,
    extensions: RwSignal<Option<ipc::ExtensionsView>>,
) -> impl IntoView {
    view! {
        <div role="tabpanel" id="catalog-panel-user" aria-labelledby="catalog-tab-user" hidden=move || tab.get() != Tab::User>
            <fieldset class="settings-group">
                <legend>"Added by you"</legend>
                <p class="settings-note">
                    "These come from the project and the global config folder, not from the recommended list."
                </p>
                {move || {
                    let Some(view) = extensions.get() else {
                        return view! { <p class="settings-note">"Nothing loaded yet."</p> }.into_any();
                    };
                    match kind {
                        Kind::Skills => view! {
                            <div>
                                {view.skills.iter().filter(|skill| !skill.official).map(|skill| {
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{skill.name.clone()}</p>
                                            <p class="settings-note">{skill.source.clone()}</p>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                        Kind::Plugins => view! {
                            <div>
                                {view.plugins.iter().filter(|plugin| plugin.source != "builtin").map(|plugin| {
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{plugin.name.clone()}</p>
                                            <p class="settings-note">{plugin.source.clone()}</p>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                        Kind::Mcps => view! {
                            <div>
                                {view.servers.iter().filter(|server| !server.builtin).map(|server| {
                                    view! {
                                        <div class="extension-row">
                                            <p class="account-name">{server.label()}</p>
                                            <p class="settings-note">{server.state()}</p>
                                        </div>
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any(),
                    }
                }}
            </fieldset>
        </div>
    }
}
