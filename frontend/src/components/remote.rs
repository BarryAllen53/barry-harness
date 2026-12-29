use std::future::Future;

use leptos::{prelude::*, task::spawn_local};

use crate::ipc;
use bh_types::ipc::ErrorEnvelope;

fn run_status(
    busy: RwSignal<bool>,
    note: RwSignal<Option<(bool, String)>>,
    task: impl Future<Output = Result<ipc::RemoteStatus, ErrorEnvelope>> + 'static,
    on_ok: impl FnOnce(ipc::RemoteStatus) + 'static,
    success: &'static str,
) {
    busy.set(true);
    spawn_local(async move {
        match task.await {
            Ok(status) => {
                on_ok(status);
                note.set(Some((false, success.to_owned())));
            }
            Err(error) => note.set(Some((true, error.message))),
        }
        busy.set(false);
    });
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn RemotePanel() -> impl IntoView {
    let status = RwSignal::new(None::<ipc::RemoteStatus>);
    let note = RwSignal::new(None::<(bool, String)>);
    let busy = RwSignal::new(false);
    let port_text = RwSignal::new(String::new());
    let username_text = RwSignal::new(String::new());
    let password_text = RwSignal::new(String::new());
    let generated = RwSignal::new(None::<String>);
    let pairing = RwSignal::new(None::<ipc::PairingLink>);

    let apply_status = move |next: ipc::RemoteStatus| {
        port_text.set(next.port.to_string());
        username_text.set(next.username.clone());
        status.set(Some(next));
    };

    let refresh = move || {
        spawn_local(async move {
            match ipc::remote_status().await {
                Ok(next) => apply_status(next),
                Err(error) => note.set(Some((true, error.message))),
            }
        });
    };
    refresh();

    Effect::new(move |_| {
        if !status.with(|current| current.as_ref().is_some_and(|s| s.running)) {
            return;
        }
        set_timeout(refresh, std::time::Duration::from_secs(4));
    });

    let status_line = move || match status.get() {
        None => "Checking remote access…".to_owned(),
        Some(current) => {
            if current.running {
                match current.network_url.clone() {
                    Some(network) => format!("Running at {} and {}", current.url, network),
                    None => format!("Running at {}", current.url),
                }
            } else if let Some(error) = current.error.clone() {
                format!("Remote access is off: {error}")
            } else if current.enabled {
                "Starting the server…".to_owned()
            } else {
                "Remote access is off.".to_owned()
            }
        }
    };

    let enabled = move || status.with(|current| current.as_ref().is_some_and(|s| s.enabled));
    let running = move || status.with(|current| current.as_ref().is_some_and(|s| s.running));
    let password_set =
        move || status.with(|current| current.as_ref().is_some_and(|s| s.password_set));
    let bind_value = move || {
        status.with(|current| {
            current
                .as_ref()
                .map_or_else(|| "localhost".to_owned(), |s| s.bind.clone())
        })
    };
    let session_count =
        move || status.with(|current| current.as_ref().map_or(0, |s| s.session_count));

    view! {
        <fieldset class="settings-group">
            <legend>"Remote access"</legend>
            <p class="settings-note">
                "Open Barry Harness in a browser on this computer, on your phone, or on another device on the same network. You sign in with the user name and password below. The password is stored only as a strong hash and never leaves this computer in readable form."
            </p>
            <p class="remote-status" role="status">{status_line}</p>
            <Show when=move || status.with(|current| current.as_ref().is_some_and(|s| s.error.is_some()))>
                <p class="remote-warning" role="alert">
                    {move || status.with(|current| current.as_ref().and_then(|s| s.error.clone()).unwrap_or_default())}
                </p>
            </Show>
            <div class="remote-actions">
                <button
                    type="button"
                    class=move || if enabled() { "button" } else { "button button-primary" }
                    disabled=move || busy.get()
                    on:click=move |_| {
                        let turn_on = !enabled();
                        if turn_on && !password_set() {
                            note.set(Some((true, "Set a password before turning remote access on.".to_owned())));
                            return;
                        }
                        note.set(None);
                        run_status(
                            busy,
                            note,
                            ipc::remote_set_enabled(turn_on),
                            apply_status,
                            if turn_on { "Remote access is on." } else { "Remote access is off." },
                        );
                    }
                >
                    {move || if enabled() { "Turn off remote access" } else { "Turn on remote access" }}
                </button>
                <button type="button" class="button button-quiet" disabled=move || busy.get() on:click=move |_| refresh()>
                    "Refresh status"
                </button>
            </div>
            <label class="field">
                <span>"Who can reach it"</span>
                <select
                    disabled=move || busy.get()
                    on:change=move |event| {
                        let bind = event_target_value(&event);
                        note.set(None);
                        run_status(
                            busy,
                            note,
                            ipc::remote_set_bind(bind),
                            apply_status,
                            "Saved.",
                        );
                    }
                >
                    <option value="localhost" selected=move || bind_value() == "localhost">"This computer only"</option>
                    <option value="network" selected=move || bind_value() == "network">"This network (own devices)"</option>
                </select>
            </label>
            <p class="settings-note">
                "This computer only accepts connections from localhost. This network also accepts connections from other devices on your local network, such as your phone. Only enable it on a network you trust, because anyone who guesses your password could control this computer."
            </p>
            <label class="field">
                <span>"Port"</span>
                <input
                    type="number"
                    min="1024"
                    max="65535"
                    prop:value=move || port_text.get()
                    on:input=move |event| port_text.set(event_target_value(&event))
                />
            </label>
            <button
                type="button"
                class="button"
                disabled=move || busy.get()
                on:click=move |_| {
                    let raw = port_text.get_untracked();
                    match raw.trim().parse::<u16>() {
                        Ok(port) if port >= 1024 => {
                            note.set(None);
                            run_status(busy, note, ipc::remote_set_port(port), apply_status, "Port saved.");
                        }
                        _ => note.set(Some((true, "Use a port between 1024 and 65535.".to_owned()))),
                    }
                }
            >
                "Apply port"
            </button>
            <label class="field">
                <span>"User name"</span>
                <input
                    type="text"
                    autocomplete="off"
                    spellcheck="false"
                    prop:value=move || username_text.get()
                    on:input=move |event| username_text.set(event_target_value(&event))
                />
            </label>
            <button
                type="button"
                class="button"
                disabled=move || busy.get()
                on:click=move |_| {
                    let name = username_text.get_untracked();
                    note.set(None);
                    run_status(busy, note, ipc::remote_set_username(name), apply_status, "User name saved. Every signed-in browser must sign in again.");
                }
            >
                "Apply user name"
            </button>
            <label class="field">
                <span>"New password"</span>
                <input
                    type="password"
                    autocomplete="new-password"
                    placeholder="At least 12 characters"
                    prop:value=move || password_text.get()
                    on:input=move |event| password_text.set(event_target_value(&event))
                />
            </label>
            <p class="settings-note">
                "Use at least 12 characters with upper case, lower case, digits or symbols, and do not reuse your user name. Changing the password signs out every browser."
            </p>
            <div class="remote-actions">
                <button
                    type="button"
                    class="button button-primary"
                    disabled=move || busy.get()
                    on:click=move |_| {
                        let secret = password_text.get_untracked();
                        if secret.is_empty() {
                            note.set(Some((true, "Type a password first, or generate one.".to_owned())));
                            return;
                        }
                        note.set(None);
                        generated.set(None);
                        busy.set(true);
                        spawn_local(async move {
                            match ipc::remote_set_password(Some(&secret), false).await {
                                Ok(reply) => {
                                    apply_status(reply.status);
                                    password_text.set(String::new());
                                    note.set(Some((false, "Password saved. Every signed-in browser must sign in again.".to_owned())));
                                }
                                Err(error) => note.set(Some((true, error.message))),
                            }
                            busy.set(false);
                        });
                    }
                >
                    "Set password"
                </button>
                <button
                    type="button"
                    class="button"
                    disabled=move || busy.get()
                    on:click=move |_| {
                        note.set(None);
                        password_text.set(String::new());
                        busy.set(true);
                        spawn_local(async move {
                            match ipc::remote_generate_password().await {
                                Ok(reply) => {
                                    apply_status(reply.status);
                                    generated.set(Some(reply.password));
                                    note.set(Some((false, "New password generated. Copy it now: it is shown only once.".to_owned())));
                                }
                                Err(error) => note.set(Some((true, error.message))),
                            }
                            busy.set(false);
                        });
                    }
                >
                    "Generate strong password"
                </button>
            </div>
            <Show when=move || generated.get().is_some()>
                <label class="field">
                    <span>"Generated password (shown once)"</span>
                    <input
                        type="text"
                        readonly=true
                        class="remote-secret"
                        prop:value=move || generated.get().unwrap_or_default()
                    />
                </label>
            </Show>
            <Show when=move || note.get().is_some()>
                <p
                    class=move || if note.with(|n| n.as_ref().is_some_and(|(error, _)| *error)) { "remote-warning" } else { "remote-ok" }
                    role="alert"
                >
                    {move || note.with(|n| n.as_ref().map_or_else(String::new, |(_, text)| text.clone()))}
                </p>
            </Show>
        </fieldset>

        <fieldset class="settings-group">
            <legend>"One-time pairing link"</legend>
            <p class="settings-note">
                "A pairing link lets you sign in on a phone or another browser without typing the password. The link works once and expires after five minutes."
            </p>
            <Show when=move || running() fallback=|| view! { <p class="settings-note">"Turn remote access on to create a pairing link."</p> }>
                <div class="remote-actions">
                    <button
                        type="button"
                        class="button button-primary"
                        disabled=move || busy.get()
                        on:click=move |_| {
                            note.set(None);
                            busy.set(true);
                            spawn_local(async move {
                                match ipc::remote_new_pairing().await {
                                    Ok(link) => pairing.set(Some(link)),
                                    Err(error) => note.set(Some((true, error.message))),
                                }
                                busy.set(false);
                            });
                        }
                    >
                        "Create one-time link"
                    </button>
                    <Show when=move || pairing.get().is_some()>
                        <button
                            type="button"
                            class="button button-quiet"
                            disabled=move || busy.get()
                            on:click=move |_| {
                                pairing.set(None);
                                run_status(busy, note, ipc::remote_clear_pairing(), apply_status, "Pairing link cancelled.");
                            }
                        >
                            "Cancel link"
                        </button>
                    </Show>
                </div>
                <Show when=move || pairing.get().is_some()>
                    <div
                        class="remote-qr"
                        inner_html=move || pairing.get().map_or_else(String::new, |link| link.qr_svg)
                    ></div>
                    <label class="field">
                        <span>"Open this link once on the other device"</span>
                        <input
                            type="text"
                            readonly=true
                            class="remote-secret"
                            prop:value=move || pairing.get().map_or_else(String::new, |link| link.url)
                        />
                    </label>
                    <p class="settings-note">
                        {move || pairing.get().map_or_else(String::new, |link| format!("This link expires in {} seconds and stops working after one sign-in.", link.expires_in_secs))}
                    </p>
                </Show>
            </Show>
        </fieldset>

        <fieldset class="settings-group">
            <legend>"Signed-in browsers"</legend>
            <p class="settings-note">
                {move || format!("{} browser session(s) are signed in right now.", session_count())}
            </p>
            <button
                type="button"
                class="button"
                disabled=move || busy.get()
                on:click=move |_| {
                    note.set(None);
                    pairing.set(None);
                    run_status(busy, note, ipc::remote_revoke_sessions(), apply_status, "Every browser session was signed out.");
                }
            >
                "Sign out every browser"
            </button>
        </fieldset>
    }
}
