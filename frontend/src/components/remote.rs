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

    let method = RwSignal::new("localhost".to_owned());
    let host_text = RwSignal::new(String::new());
    let selected_address = RwSignal::new(String::new());
    let expires = RwSignal::new(0.0);
    let remaining = RwSignal::new(0_u64);
    let refreshing = RwSignal::new(false);
    let apply_status = move |next: ipc::RemoteStatus| {
        let previous = status.get_untracked();
        if previous
            .as_ref()
            .is_none_or(|old| old.bind != next.bind || old.host != next.host)
        {
            method.set(next.bind.clone());
            host_text.set(next.host.clone());
        }
        if previous.as_ref().is_none_or(|old| {
            old.port.to_string() == port_text.get_untracked() || old.port != next.port
        }) {
            port_text.set(next.port.to_string());
        }
        if previous.as_ref().is_none_or(|old| {
            old.username == username_text.get_untracked() || old.username != next.username
        }) {
            username_text.set(next.username.clone());
        }
        if !next.addresses.contains(&selected_address.get_untracked()) {
            selected_address.set(next.network_url.clone().unwrap_or_default());
        }
        if pairing.with_untracked(|link| {
            link.as_ref()
                .is_some_and(|link| Some(&link.id) != next.pairing_id.as_ref())
        }) {
            pairing.set(None);
        }
        status.set(Some(next));
    };

    let refresh = move || {
        if refreshing.get_untracked() || busy.get_untracked() {
            return;
        }
        refreshing.set(true);
        let previous = status.get_untracked();
        let link = pairing.get_untracked();
        spawn_local(async move {
            let result = ipc::remote_status().await;
            if refreshing.try_set(false).is_some()
                || busy.get_untracked()
                || previous != status.get_untracked()
                || link != pairing.get_untracked()
            {
                return;
            }
            match result {
                Ok(next) if previous.as_ref() != Some(&next) => apply_status(next),
                Ok(_) => {}
                Err(error) => note.set(Some((true, error.message))),
            }
        });
    };
    refresh();
    if let Ok(timer) = set_interval_with_handle(refresh, std::time::Duration::from_secs(4)) {
        on_cleanup(move || timer.clear());
    }
    if let Ok(timer) = set_interval_with_handle(
        move || {
            if pairing.with_untracked(Option::is_some) {
                let seconds = ((expires.get_untracked() - js_sys::Date::now()) / 1000.0)
                    .ceil()
                    .max(0.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                remaining.set(seconds as u64);
                if seconds == 0.0 {
                    pairing.set(None);
                }
            }
        },
        std::time::Duration::from_secs(1),
    ) {
        on_cleanup(move || timer.clear());
    }

    let status_line = move || match status.get() {
        None => "Checking remote access…".to_owned(),
        Some(current) => {
            if current.running {
                let mut addresses = vec![current.url.clone()];
                addresses.extend(current.addresses.clone());
                format!("Running at {}", addresses.join(", "))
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
    let server_method = move || matches!(method.get().as_str(), "server" | "proxy" | "ssh");
    let apply_connection = move || {
        note.set(None);
        run_status(
            busy,
            note,
            ipc::remote_set_bind(method.get_untracked(), host_text.get_untracked()),
            apply_status,
            "Connection method saved.",
        );
    };
    let certificate_action = move |action: &'static str, message: &'static str| {
        let Some(fingerprint) =
            status.with_untracked(|s| s.as_ref().and_then(|s| s.root_fingerprint.clone()))
        else {
            return;
        };
        note.set(None);
        run_status(
            busy,
            note,
            async move { ipc::remote_certificate(action, &fingerprint).await },
            apply_status,
            message,
        );
    };
    let trusted = move || status.with(|s| s.as_ref().and_then(|s| s.trusted));
    let session_count =
        move || status.with(|current| current.as_ref().map_or(0, |s| s.session_count));

    view! {
        <fieldset class="settings-group">
            <legend>"Remote access"</legend>
            <p class="settings-note">
                "Open Barry Harness in a browser on this computer, on your phone, or on another device on the same network. You sign in with the user name and password below. Barry uses HTTPS and stores only a salted password hash. Before signing in, verify the certificate fingerprint against the one on the desktop."
            </p>
            <p class="remote-status" role="status">{status_line}</p>
            <p class="settings-note" style="overflow-wrap:anywhere">{move || status.with(|s| s.as_ref().and_then(|s| s.fingerprint.as_ref()).map(|value| format!("SHA-256 certificate fingerprint: {value}")))}</p>
            <Show when=move || running() && !ipc::remote_mode()>
                <fieldset class="settings-group">
                    <legend>"HTTPS trust"</legend>
                    <p class="settings-note" style="overflow-wrap:anywhere">{move || status.with(|s| s.as_ref().and_then(|s| s.root_fingerprint.as_ref()).map(|value| format!("Root SHA-256: {value}")))}</p>
                    <p>{move || match trusted() {
                        Some(true) => "This root is installed for your Windows account. Reopen your browser if a warning persists.",
                        Some(false) => "This root is not installed for your Windows account. Confirm the Windows prompt to trust it.",
                        None => "Checking Windows certificate trust…",
                    }}</p>
                    <div class="remote-actions">
                        <button type="button" class="button" disabled=move || busy.get() || trusted().is_none()
                            on:click=move |_| if trusted() == Some(true) {
                                certificate_action("remove", "Certificate trust removed for this Windows account.");
                            } else {
                                certificate_action("install", "Certificate trusted for this Windows account.");
                            }>
                            {move || if trusted() == Some(true) {"Remove Windows trust"} else {"Trust on this PC"}}
                        </button>
                        <button type="button" class="button" disabled=move || busy.get()
                            on:click=move |_| certificate_action("export", "Public root certificate exported.")>"Export public certificate"</button>
                    </div>
                    <p class="settings-note">"For another device, transfer the exported .crt file securely. Check its root fingerprint before installing it as a trusted CA. A new network address or certificate renewal may require another installation."</p>
                </fieldset>
            </Show>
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
                <span>"Connection method"</span>
                <select disabled=move || busy.get() on:change=move |event| {
                    method.set(event_target_value(&event));
                    if !server_method() {apply_connection();}
                }>
                    {[
                        ("localhost", "This computer only"),
                        ("network", "This network (own devices)"),
                        ("server", "Server — direct HTTPS"),
                        ("proxy", "Server — reverse proxy or HTTPS tunnel"),
                        ("ssh", "Server — SSH port forwarding"),
                    ].into_iter().map(|(value,label)|view!{
                        <option value=value selected=move || method.get()==value>{label}</option>
                    }).collect_view()}
                </select>
            </label>
            <Show when=server_method>
                <label class="field">
                    <span>"Server domain, IPv4 or IPv6 address"</span>
                    <input type="text" autocomplete="off" spellcheck="false" placeholder="barry.example.com"
                        prop:value=move || host_text.get() on:input=move |event| host_text.set(event_target_value(&event)) />
                </label>
                <p class="settings-note">{move || match method.get().as_str() {
                    "server" => "Barry listens on all IPv4 and IPv6 interfaces. Point your DNS A or AAAA record to this server or use its IP address. Allow the selected TCP port only for trusted clients. Use port 443 for a URL without a port number. Install the Barry root certificate on each client.",
                    "proxy" => "Barry listens only on 127.0.0.1. Configure your reverse proxy or tunnel on this server to serve the public hostname over HTTPS on port 443 and forward to Barry over HTTPS. Verify the upstream certificate using the exported Barry root.",
                    _ => "Barry listens only on 127.0.0.1. Run the SSH command on your client with your server login. Keep SSH connected and open Barry’s localhost address on that client.",
                }}</p>
                <button type="button" class="button" disabled=move || busy.get() || host_text.get().trim().is_empty() on:click=move |_| apply_connection()>"Apply server connection"</button>
            </Show>
            <Show when=move || !server_method()>
                <p class="settings-note">"This computer only accepts local connections. This network listens on all IPv4 and IPv6 interfaces. Use a firewall to limit access to trusted devices."</p>
            </Show>
            <p class="settings-note" style="overflow-wrap:anywhere">{move || status.with(|s| s.as_ref().and_then(|s| match s.bind.as_str() {
                "ssh" => Some(format!("ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:{0}:127.0.0.1:{0} {1}",s.port,s.host)),
                "proxy" => Some(format!("Upstream: https://127.0.0.1:{}/",s.port)),
                _ => None,
            }))}</p>
            <label class="field">
                <span>"Port"</span>
                <input
                    type="number"
                    min="443"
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
                        Ok(port) if port == 443 || port >= 1024 => {
                            note.set(None);
                            run_status(busy, note, ipc::remote_set_port(port), apply_status, "Port saved.");
                        }
                        _ => note.set(Some((true, "Use 443 or a port between 1024 and 65535.".to_owned()))),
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
                <Show when=move || status.with(|s| s.as_ref().is_some_and(|s| s.addresses.len() > 1))>
                    <label class="field">
                        <span>"Pairing address"</span>
                        <select on:change=move |event| selected_address.set(event_target_value(&event))>
                            {move || status.get().map(|s| s.addresses.into_iter().map(|address| {
                                let selected = address == selected_address.get_untracked();
                                view! { <option selected=selected value=address.clone()>{address.clone()}</option> }
                            }).collect_view())}
                        </select>
                    </label>
                </Show>
                <div class="remote-actions">
                    <button
                        type="button"
                        class="button button-primary"
                        disabled=move || busy.get()
                        on:click=move |_| {
                            note.set(None);
                            busy.set(true);
                            spawn_local(async move {
                                let address = selected_address.get_untracked();
                                match ipc::remote_new_pairing((!address.is_empty()).then_some(address)).await {
                                    Ok(link) => {
                                        remaining.set(link.expires_in_secs);
                                        expires.set(js_sys::Date::now() + f64::from(u32::try_from(link.expires_in_secs).unwrap_or_default()) * 1000.0);
                                        status.update(|current| {
                                            if let Some(current) = current { current.pairing_id = Some(link.id.clone()); }
                                        });
                                        pairing.set(Some(link));
                                    }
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
                        {move || pairing.get().map_or_else(String::new, |_| format!("This link expires in {} seconds and stops working after one sign-in.", remaining.get()))}
                    </p>
                </Show>
            </Show>
        </fieldset>

        <fieldset class="settings-group">
            <legend>"Signed-in browsers"</legend>
            <Show when=ipc::remote_mode>
                <button type="button" class="button" disabled=move || busy.get() on:click=move |_| {
                    busy.set(true);
                    spawn_local(async move {
                        if let Err(error) = ipc::remote_logout().await {
                            note.set(Some((true, error.message)));
                        }
                        busy.set(false);
                    });
                }>"Sign out of this browser"</button>
            </Show>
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
