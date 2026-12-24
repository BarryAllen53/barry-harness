use leptos::{ev, prelude::*, task::spawn_local};

use crate::{components::catalog::Catalog, ipc, logic::service_id::service_id};

pub fn list_note(status: ipc::ProviderStatus) -> Option<String> {
    match status.state {
        ipc::ListState::Ok => status.message.filter(|message| !message.is_empty()),
        ipc::ListState::Stale => Some("Showing a saved model list".to_owned()),
        ipc::ListState::NeedsLogin => Some("Sign in again".to_owned()),
        ipc::ListState::Error => Some("Could not list models".to_owned()),
        ipc::ListState::Loading => Some("Loading models".to_owned()),
    }
}

fn badge(source: Option<ipc::KeySource>) -> &'static str {
    match source {
        Some(ipc::KeySource::Stored) => "Key saved",
        Some(ipc::KeySource::Environment) => "Key from environment",
        Some(ipc::KeySource::NotNeeded) => "No key needed",
        None => "Add a key",
    }
}

fn connection(source: Option<ipc::KeySource>, enabled: bool) -> &'static str {
    match (source, enabled) {
        (None, _) => "Not connected. Paste an API key below to use this service.",
        (Some(ipc::KeySource::Stored), true) => "Connected. Its models are in the model list.",
        (Some(ipc::KeySource::Environment), true) => {
            "Connected with a key from an environment variable. Its models are in the model list."
        }
        (Some(ipc::KeySource::NotNeeded), true) => {
            "Runs on your computer and needs no key. Its models are in the model list."
        }
        (Some(ipc::KeySource::Environment), false) => {
            "A key was found in an environment variable. Turn on \"Show its models\" to use it."
        }
        (Some(_), false) => "Its models are hidden. Turn on \"Show its models\" to use it.",
    }
}

fn host_of(base_url: &str) -> String {
    base_url
        .split("://")
        .nth(1)
        .unwrap_or(base_url)
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn reload(providers: RwSignal<Vec<ipc::ProviderInfo>>, note: RwSignal<Option<String>>) {
    spawn_local(async move {
        match ipc::providers_list().await {
            Ok(list) => providers.set(list),
            Err(error) => note.set(Some(error.message)),
        }
    });
}

#[component]
pub fn ServiceList(providers: RwSignal<Vec<ipc::ProviderInfo>>, catalog: Catalog) -> impl IntoView {
    view! {
        <h2 class="provider-section">"Services you connect with an API key"</h2>
        <p class="settings-note">
            "Open a service, paste the API key from your account on that service, and select Save key. Its models then appear in the model list."
        </p>
        <For
            each=move || {
                providers
                    .get()
                    .into_iter()
                    .filter(|provider| !provider.built_in())
                    .collect::<Vec<_>>()
            }
            key=|provider| provider.id.clone()
            children=move |provider| view! { <ServiceMenu provider=provider providers=providers catalog=catalog /> }
        />
        <AddService providers=providers />
    }
}

#[component]
fn ServiceMenu(
    provider: ipc::ProviderInfo,
    providers: RwSignal<Vec<ipc::ProviderInfo>>,
    catalog: Catalog,
) -> impl IntoView {
    let id = provider.id.clone();
    let name = provider.name.clone();
    let custom = provider.custom();
    let host = host_of(&provider.base_url);
    let current = {
        let id = id.clone();
        Memo::new(move |_| {
            providers.with(|list| {
                list.iter()
                    .find(|entry| entry.id == id)
                    .map_or((None, false), |entry| (entry.key_source, entry.enabled))
            })
        })
    };
    let source = move || current.get().0;
    let enabled = move || current.get().1;
    let key_input = RwSignal::new(String::new());
    let note = RwSignal::new(None::<String>);
    let stored_id = StoredValue::new(id.clone());
    let stored_name = StoredValue::new(name.clone());
    let freebuff = id == "freebuff";
    let key_label = if freebuff { "Router key" } else { "API key" };
    let connecting = RwSignal::new(false);
    let connect = move |_| {
        if connecting.get_untracked() {
            return;
        }
        connecting.set(true);
        note.set(Some(
            "Setting up Freebuff. Complete sign-in in your browser if prompted.".to_owned(),
        ));
        spawn_local(async move {
            let result = ipc::freebuff_connect().await;
            connecting.try_set(false);
            match result {
                Ok(list) => {
                    providers.try_set(list);
                    key_input.try_set(String::new());
                    note.try_set(Some("Freebuff is running. Refreshing models...".to_owned()));
                    catalog.retry(Some("freebuff".to_owned()));
                }
                Err(error) => {
                    note.try_set(Some(error.message));
                }
            }
        });
    };
    let save = move || {
        let key = key_input.get_untracked();
        if key.trim().is_empty() {
            note.set(Some(if freebuff {
                "Paste your router key first.".to_owned()
            } else {
                "Paste an API key first.".to_owned()
            }));
            return;
        }
        let id = stored_id.get_value();
        let name = stored_name.get_value();
        spawn_local(async move {
            match ipc::credential_set(&id, &key).await {
                Ok(_) => {
                    key_input.set(String::new());
                    note.set(Some(format!(
                        "{name} key saved. Its models are now in the model list."
                    )));
                    reload(providers, note);
                }
                Err(error) => note.set(Some(error.message)),
            }
        });
    };
    let remove = move |_| {
        let id = stored_id.get_value();
        spawn_local(async move {
            match ipc::credential_delete(&id).await {
                Ok(_) => {
                    note.set(Some(format!("{key_label} removed.")));
                    reload(providers, note);
                }
                Err(error) => note.set(Some(error.message)),
            }
        });
    };
    let toggle_id = id.clone();
    let delete_id = id.clone();
    let status_id = id.clone();
    let placeholder = StoredValue::new(if freebuff {
        "Paste your router key".to_owned()
    } else {
        format!("Paste your {name} API key")
    });
    let privacy = StoredValue::new(format!(
        "The key is stored on this computer and only sent to {host}."
    ));
    let website = StoredValue::new(provider.notes_url.clone());
    let website_label = StoredValue::new(if freebuff {
        "Open the Freebuff2API setup guide".to_owned()
    } else {
        format!("Open the {name} website to get a key")
    });
    view! {
        <details class="provider-menu">
            <summary>
                <span class="provider-menu-name">{name.clone()}</span>
                <span
                    class="provider-badge"
                    class:provider-badge-ready=move || source().is_some()
                >
                    {move || badge(source())}
                </span>
            </summary>
            <fieldset class="settings-group">
                <legend>{name.clone()}</legend>
                <div class="account">
                    {freebuff.then(|| view! {
                        <p class="account-status">
                            "Connect with Node.js and npm on Windows x64. Barry installs Freebuff, Bun and the third-party Freebuff2API router locally. The router reads your Freebuff credentials and processes your chats. Barry starts the router on launch while enabled. Remove the key to stop it."
                        </p>
                        <div class="account-row">
                            <button type="button" class="button button-primary"
                                disabled=move || connecting.get() || ipc::in_browser_only()
                                on:click=connect>
                                {move || if connecting.get() { "Connecting..." } else { "Connect Freebuff" }}
                            </button>
                        </div>
                        <details class="provider-setup">
                            <summary>"Manual setup on Windows"</summary>
                            <p>
                                "Freebuff2API is a third-party router. It can read your Freebuff sign-in credentials and processes your chats. Review the setup guide below before running it."
                            </p>
                            <ol>
                                <li>
                                    "Install Node.js and Bun. Open PowerShell and sign in through your browser."
                                    <code>"npx.cmd --yes freebuff@0.2.39 login"</code>
                                </li>
                                <li>
                                    "In the same window, generate a private router key. Copy the value it prints."
                                    <code>"$env:ROUTER_KEY = [guid]::NewGuid().ToString(); $env:ROUTER_KEY"</code>
                                </li>
                                <li>
                                    "Start the router and keep PowerShell open while chatting."
                                    <code>"$env:HOME = $HOME; bunx.cmd freebuff2api@1.0.3"</code>
                                </li>
                                <li>
                                    "Paste the key from step 2 into Router key below, select Save key, then choose a model. Never paste your Freebuff account token into Barry."
                                </li>
                            </ol>
                            <p>
                                "To restart in the same window, repeat step 3. In a new PowerShell window, repeat steps 2–4 and save the new key."
                            </p>
                        </details>
                    })}
                    <p class="account-status" role="status">
                        {move || {
                            let state = if freebuff && source().is_none() {
                                "Select Connect Freebuff or enter a key for a router you run yourself."
                            } else {
                                connection(source(), enabled())
                            };
                            match catalog.state_of(&status_id).and_then(list_note) {
                                Some(listing) => format!("{state} {listing}."),
                                None => state.to_owned(),
                            }
                        }}
                    </p>
                    <Show when=move || source() != Some(ipc::KeySource::NotNeeded)>
                        <div class="account-row">
                            <label class="field">
                                <span>{key_label}</span>
                                <input
                                    type="password"
                                    autocomplete="off"
                                    spellcheck="false"
                                    placeholder=placeholder.get_value()
                                    prop:value=move || key_input.get()
                                    on:input=move |event| key_input.set(event_target_value(&event))
                                    on:keydown=move |event: ev::KeyboardEvent| {
                                        if event.key() == "Enter" {
                                            event.prevent_default();
                                            save();
                                        }
                                    }
                                />
                            </label>
                            <button
                                type="button"
                                class="button button-primary"
                                disabled=move || connecting.get() || key_input.get().trim().is_empty()
                                on:click=move |_| save()
                            >
                                "Save key"
                            </button>
                            <Show when=move || source() == Some(ipc::KeySource::Stored)>
                                <button
                                    type="button"
                                    class="button"
                                    on:click=remove
                                >
                                    "Remove key"
                                </button>
                            </Show>
                        </div>
                        <p class="settings-note">{privacy.get_value()}</p>
                        {website.get_value().map(|url| view! {
                            <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">
                                {website_label.get_value()}
                            </a>
                        })}
                    </Show>
                    {move || note.get().map(|text| view! { <p class="settings-message" role="status">{text}</p> })}
                    <label class="field field-inline">
                        <input
                            type="checkbox"
                            prop:checked=enabled
                            on:change={
                                let id = toggle_id.clone();
                                move |event| {
                                    let on = event_target_checked(&event);
                                    let id = id.clone();
                                    spawn_local(async move {
                                        match ipc::provider_enable(&id, on).await {
                                            Ok(list) => providers.set(list),
                                            Err(error) => note.set(Some(error.message)),
                                        }
                                    });
                                }
                            }
                        />
                        <span>"Show its models in the model list"</span>
                    </label>
                    <p class="settings-note">{format!("Address: {}", provider.base_url)}</p>
                    {custom.then(|| view! {
                        <div class="account-row">
                            <button
                                type="button"
                                class="button"
                                on:click={
                                    let id = delete_id.clone();
                                    move |_| {
                                        let id = id.clone();
                                        spawn_local(async move {
                                            match ipc::custom_provider_delete(&id).await {
                                                Ok(list) => providers.set(list),
                                                Err(error) => note.set(Some(error.message)),
                                            }
                                        });
                                    }
                                }
                            >
                                "Delete this service"
                            </button>
                        </div>
                    })}
                </div>
            </fieldset>
        </details>
    }
}

#[component]
fn AddService(providers: RwSignal<Vec<ipc::ProviderInfo>>) -> impl IntoView {
    let name = RwSignal::new(String::new());
    let base = RwSignal::new(String::new());
    let key = RwSignal::new(String::new());
    let protocol = RwSignal::new("openai_chat".to_owned());
    let auth = RwSignal::new("bearer".to_owned());
    let header = RwSignal::new(String::new());
    let models_path = RwSignal::new("/models".to_owned());
    let model_ids = RwSignal::new(String::new());
    let note = RwSignal::new(None::<String>);
    let add = move |_| {
        let taken: Vec<String> =
            providers.with_untracked(|list| list.iter().map(|entry| entry.id.clone()).collect());
        let label = name.get_untracked().trim().to_owned();
        if label.is_empty() {
            note.set(Some("Give the service a name.".to_owned()));
            return;
        }
        let id = service_id(&label, &taken);
        let draft = ipc::CustomProviderDraft {
            id: id.clone(),
            name: label.clone(),
            base_url: base.get_untracked(),
            protocol: protocol.get_untracked(),
            auth: auth.get_untracked(),
            auth_header: header.get_untracked(),
            models_path: models_path.get_untracked(),
            model_ids: model_ids.get_untracked(),
        };
        let secret = key.get_untracked();
        let keyless = auth.get_untracked() == "none";
        spawn_local(async move {
            let list = match ipc::custom_provider_save(&draft).await {
                Ok(list) => list,
                Err(error) => {
                    note.set(Some(error.message));
                    return;
                }
            };
            providers.set(list);
            name.set(String::new());
            base.set(String::new());
            key.set(String::new());
            model_ids.set(String::new());
            if keyless || secret.trim().is_empty() {
                note.set(Some(format!(
                    "{label} added. Open it above to paste its API key."
                )));
                return;
            }
            match ipc::credential_set(&id, &secret).await {
                Ok(_) => {
                    note.set(Some(format!("{label} added and its key saved.")));
                    reload(providers, note);
                }
                Err(error) => note.set(Some(format!(
                    "{label} added, but its key was not saved: {}",
                    error.message
                ))),
            }
        });
    };
    view! {
        <details class="provider-menu">
            <summary>
                <span class="provider-menu-name">"Add a service that isn't listed"</span>
            </summary>
            <fieldset class="settings-group">
                <legend>"New service"</legend>
                <div class="account">
                    <p class="settings-note">
                        "Use this for any service that works like OpenAI or Anthropic. Its documentation gives the API address, which often ends in /v1."
                    </p>
                    <label class="field">
                        <span>"Name"</span>
                        <input
                            type="text"
                            placeholder="For example: My AI service"
                            prop:value=move || name.get()
                            on:input=move |event| name.set(event_target_value(&event))
                        />
                    </label>
                    <label class="field">
                        <span>"API address"</span>
                        <input
                            type="url"
                            autocomplete="off"
                            spellcheck="false"
                            placeholder="https://api.example.com/v1"
                            prop:value=move || base.get()
                            on:input=move |event| base.set(event_target_value(&event))
                        />
                    </label>
                    <Show when=move || auth.get() != "none">
                        <label class="field">
                            <span>"API key"</span>
                            <input
                                type="password"
                                autocomplete="off"
                                spellcheck="false"
                                placeholder="Paste the key from your account on that service"
                                prop:value=move || key.get()
                                on:input=move |event| key.set(event_target_value(&event))
                            />
                        </label>
                    </Show>
                    <details class="provider-advanced">
                        <summary>"Advanced settings"</summary>
                        <p class="settings-note">
                            "Most services work with the defaults. Change these only if the service's documentation says so."
                        </p>
                        <div class="account-row">
                            <label class="field">
                                <span>"API format"</span>
                                <select
                                    prop:value=move || protocol.get()
                                    on:change=move |event| protocol.set(event_target_value(&event))
                                >
                                    <option value="openai_chat" selected=move || protocol.get() == "openai_chat">"OpenAI chat completions (most common)"</option>
                                    <option value="openai_responses" selected=move || protocol.get() == "openai_responses">"OpenAI responses"</option>
                                    <option value="anthropic_messages" selected=move || protocol.get() == "anthropic_messages">"Anthropic messages"</option>
                                </select>
                            </label>
                            <label class="field">
                                <span>"How the key is sent"</span>
                                <select
                                    prop:value=move || auth.get()
                                    on:change=move |event| auth.set(event_target_value(&event))
                                >
                                    <option value="bearer" selected=move || auth.get() == "bearer">"Authorization: Bearer (most common)"</option>
                                    <option value="x_api_key" selected=move || auth.get() == "x_api_key">"x-api-key header"</option>
                                    <option value="header" selected=move || auth.get() == "header">"Another header"</option>
                                    <option value="none" selected=move || auth.get() == "none">"No key needed"</option>
                                </select>
                            </label>
                        </div>
                        <Show when=move || auth.get() == "header">
                            <label class="field">
                                <span>"Header name"</span>
                                <input
                                    type="text"
                                    autocomplete="off"
                                    spellcheck="false"
                                    placeholder="For example: api-key"
                                    prop:value=move || header.get()
                                    on:input=move |event| header.set(event_target_value(&event))
                                />
                            </label>
                        </Show>
                        <div class="account-row">
                            <label class="field">
                                <span>"Model list path"</span>
                                <input
                                    type="text"
                                    autocomplete="off"
                                    spellcheck="false"
                                    placeholder="/models"
                                    prop:value=move || models_path.get()
                                    on:input=move |event| models_path.set(event_target_value(&event))
                                />
                            </label>
                            <label class="field">
                                <span>"Model names, if it has no model list"</span>
                                <input
                                    type="text"
                                    autocomplete="off"
                                    spellcheck="false"
                                    placeholder="model-one, model-two"
                                    prop:value=move || model_ids.get()
                                    on:input=move |event| model_ids.set(event_target_value(&event))
                                />
                            </label>
                        </div>
                    </details>
                    <div class="account-row">
                        <button type="button" class="button button-primary" on:click=add>
                            "Add service"
                        </button>
                    </div>
                    {move || note.get().map(|text| view! { <p class="settings-message" role="status">{text}</p> })}
                </div>
            </fieldset>
        </details>
    }
}
