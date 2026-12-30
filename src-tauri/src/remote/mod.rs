#![allow(clippy::needless_pass_by_value)]

pub mod auth;
mod dispatch;
mod files;
mod server;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use auth::{Auth, hash_password, validate_password, validate_username};
use bh_config::{
    REMOTE_BIND_LOCALHOST, REMOTE_BIND_NETWORK, REMOTE_BIND_PROXY, REMOTE_BIND_SERVER,
    REMOTE_BIND_SSH, REMOTE_USERNAME_DEFAULT, RemoteSettings,
};
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Listener as _, Manager as _};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::{commands::AppState, errors};
use bh_types::ipc::ErrorEnvelope;

const REBIND_ATTEMPTS: u32 = 20;
const REBIND_WAIT: Duration = Duration::from_millis(50);
const EVENT_NAMES: [&str; 11] = [
    "agent-message",
    "powershell-event",
    "sessions-changed",
    "tasks-changed",
    "task-finished",
    "update-available",
    "update-progress",
    "models-changed",
    "extensions-changed",
    "settings-changed",
    "menu",
];

struct Running {
    endpoint: (String, String),
    root: Vec<u8>,
    fingerprint: String,
    hosts: Vec<IpAddr>,
    cancel: CancellationToken,
    address: SocketAddr,
}

pub struct RemoteManager {
    lifecycle: Mutex<()>,
    auth: Arc<RwLock<Arc<Auth>>>,
    server: Mutex<Option<Running>>,
    error: Mutex<Option<String>>,
    events: broadcast::Sender<String>,
}

impl Default for RemoteManager {
    fn default() -> Self {
        let (events, _) = broadcast::channel(512);
        Self {
            lifecycle: Mutex::default(),
            auth: Arc::new(RwLock::new(Arc::new(Auth::new(
                REMOTE_USERNAME_DEFAULT.to_owned(),
                String::new(),
            )))),
            server: Mutex::default(),
            error: Mutex::default(),
            events,
        }
    }
}

impl RemoteManager {
    #[must_use]
    pub fn auth(&self) -> Arc<Auth> {
        self.auth
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_error(&self, error: Option<String>) {
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = error;
    }

    fn set_auth(&self, next: Auth) {
        *self.auth.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(next);
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub enabled: bool,
    pub running: bool,
    pub bind: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password_set: bool,
    pub url: String,
    pub network_url: Option<String>,
    pub addresses: Vec<String>,
    pub fingerprint: Option<String>,
    pub root_fingerprint: Option<String>,
    pub trusted: Option<bool>,
    pub pairing_id: Option<String>,
    pub session_count: usize,
    pub pairing_ttl_secs: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingLink {
    pub token: String,
    pub id: String,
    pub url: String,
    pub qr_svg: String,
    pub expires_in_secs: u64,
}

pub(crate) fn qr_svg(text: &str) -> String {
    use qrcode::render::svg;
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else {
        return String::new();
    };
    let rendered = code
        .render::<svg::Color>()
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    rendered
        .find("<svg")
        .map_or_else(String::new, |start| rendered[start..].to_owned())
}

fn manager(app: &AppHandle) -> tauri::State<'_, RemoteManager> {
    app.state::<RemoteManager>()
}

fn invalid(message: &str) -> ErrorEnvelope {
    errors::invalid_request(message, "remote")
}

fn network_hosts() -> Vec<IpAddr> {
    let mut hosts: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|interface| interface.ip())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast())
        .filter(|ip| !matches!(ip, IpAddr::V6(ip) if ip.is_unicast_link_local()))
        .collect();
    hosts.sort_by_key(|ip| match ip {
        IpAddr::V4(v4) => (
            u8::from(!v4.is_private()) + u8::from(v4.is_link_local()) * 3,
            *ip,
        ),
        IpAddr::V6(v6) => (2 + u8::from(!v6.is_unique_local()), *ip),
    });
    hosts.dedup();
    hosts
}

fn primary_url(settings: &RemoteSettings, host: IpAddr) -> String {
    format!("https://{}/", SocketAddr::new(host, settings.port))
}

pub fn status(app: &AppHandle) -> RemoteStatus {
    let state = app.state::<AppState>();
    let settings = state.settings().remote.clone();
    let manager = manager(app);
    let (fingerprint, hosts, root) = manager
        .server
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map_or_else(Default::default, |item| {
            (
                Some(item.fingerprint.clone()),
                item.hosts.clone(),
                Some(item.root.clone()),
            )
        });
    let addresses: Vec<_> = hosts.iter().map(|ip| primary_url(&settings, *ip)).collect();
    let network_url = settings.public_url().or_else(|| addresses.first().cloned());
    let auth = manager.auth();
    RemoteStatus {
        enabled: settings.enabled,
        running: fingerprint.is_some(),
        root_fingerprint: root.as_deref().map(server::Identity::digest),
        trusted: None,
        fingerprint,
        addresses,
        pairing_id: auth.pairing_id(),
        bind: settings.bind.clone(),
        host: settings.host.clone(),
        port: settings.port,
        username: settings.username.clone(),
        password_set: settings.password_set(),
        url: settings
            .public_url()
            .unwrap_or_else(|| primary_url(&settings, IpAddr::V4(Ipv4Addr::LOCALHOST))),
        network_url,
        session_count: auth.session_count(),
        pairing_ttl_secs: Auth::pairing_ttl_secs(),
        error: manager
            .error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone(),
    }
}

fn current_settings(app: &AppHandle) -> bh_config::Settings {
    app.state::<AppState>().settings()
}

fn store_settings(
    app: &AppHandle,
    revision: u64,
    settings: bh_config::Settings,
) -> Result<(), ErrorEnvelope> {
    let state = app.state::<AppState>();
    state.replace_settings_at(revision, settings)?;
    Ok(())
}

fn sync_auth(app: &AppHandle) {
    let settings = current_settings(app).remote;
    let has_hash = settings.password_set();
    let username = if settings.username.is_empty() {
        REMOTE_USERNAME_DEFAULT.to_owned()
    } else {
        settings.username.clone()
    };
    let hash = if has_hash {
        settings.password_hash.clone()
    } else {
        String::new()
    };
    let manager = manager(app);
    let current = manager.auth();
    if current.username() == username && current.password_hash() == hash {
        return;
    }
    let file = bh_config::settings_path().with_file_name("remote-sessions.json");
    manager.set_auth(Auth::new(username, hash).with_file(file));
}

fn bind_listener(address: SocketAddr) -> std::io::Result<TcpListener> {
    if address.is_ipv4() {
        return TcpListener::bind(address);
    }
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    socket.set_only_v6(false)?;
    socket.bind(&address.into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

fn listen(address: SocketAddr, reused: bool) -> std::io::Result<TcpListener> {
    let mut attempts = if reused { REBIND_ATTEMPTS } else { 1 };
    loop {
        attempts -= 1;
        match bind_listener(address) {
            Ok(listener) => {
                listener.set_nonblocking(true)?;
                return Ok(listener);
            }
            Err(error) if attempts == 0 => return Err(error),
            Err(_) => std::thread::sleep(REBIND_WAIT),
        }
    }
}

fn stop(app: &AppHandle) {
    let manager = manager(app);
    let mut server = manager
        .server
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(running) = server.take() {
        running.cancel.cancel();
    }
}

pub fn apply(app: &AppHandle) {
    let manager = manager(app);
    let _guard = manager
        .lifecycle
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let settings = current_settings(app).remote;
    sync_auth(app);
    let desired = settings.enabled && settings.password_set();
    let address: SocketAddr = match settings.listen_address().parse::<IpAddr>() {
        Ok(ip) => SocketAddr::from((ip, settings.port)),
        Err(_) => return,
    };
    let endpoint = (settings.bind.clone(), settings.host.clone());
    let current = manager
        .server
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|running| (running.address, running.endpoint.clone()));
    if !desired {
        stop(app);
        manager.set_error(if current.is_some() && manager.auth().revoke_sessions().is_err() {
            Some("Remote access stopped, but saved sessions could not be removed. Check file permissions and sign out every browser again.".to_owned())
        } else { None });
        return;
    }
    if current
        .as_ref()
        .is_some_and(|(bound, previous)| *bound == address && previous == &endpoint)
    {
        return;
    }
    stop(app);
    manager.auth().clear_pairing();
    let listener = match listen(address, current.is_some()) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error, %address, "the remote server could not listen");
            manager.set_error(Some(format!(
                "Port {} could not be opened. Another program may be using it; choose a different port. ({error})",
                address.port()
            )));
            return;
        }
    };
    let certificate_hosts = if matches!(
        settings.bind.as_str(),
        REMOTE_BIND_LOCALHOST | REMOTE_BIND_NETWORK
    ) {
        network_hosts()
    } else {
        Vec::new()
    };
    let domain = (settings.bind == REMOTE_BIND_SERVER).then_some(settings.host.as_str());
    let identity = match server::Identity::load(&certificate_hosts, domain) {
        Ok(identity) => identity,
        Err(error) => {
            manager.set_error(Some(format!(
                "Could not load the HTTPS certificate: {error}"
            )));
            return;
        }
    };
    let fingerprint = identity.fingerprint();
    let root = identity.root.clone();
    let config = match identity.into_config() {
        Ok(config) => config,
        Err(error) => {
            manager.set_error(Some(format!("Could not configure HTTPS: {error}")));
            return;
        }
    };
    manager.set_error(None);
    let cancel = CancellationToken::new();
    {
        let mut server = manager
            .server
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *server = Some(Running {
            root,
            fingerprint,
            endpoint,
            hosts: if settings.bind == REMOTE_BIND_NETWORK {
                certificate_hosts
            } else {
                Vec::new()
            },
            cancel: cancel.clone(),
            address,
        });
    }
    server::spawn_server(
        app.clone(),
        listener,
        settings.public_url(),
        manager.events.clone(),
        cancel,
        config,
    );
}

pub fn initialize(app: &AppHandle) {
    let sender = manager(app).events.clone();
    for name in EVENT_NAMES {
        let sender = sender.clone();
        let _ = app.listen_any(name, move |event| {
            let payload = event.payload();
            let line = json!({
                "event": name,
                "payload": serde_json::from_str::<serde_json::Value>(payload).unwrap_or(serde_json::Value::Null),
            });
            let _ = sender.send(line.to_string());
        });
    }
    apply(app);
}

fn save(
    app: &AppHandle,
    change: impl FnOnce(&mut RemoteSettings) -> Result<(), ErrorEnvelope>,
) -> Result<RemoteStatus, ErrorEnvelope> {
    let revision = app.state::<AppState>().settings_revision();
    let mut settings = current_settings(app);
    change(&mut settings.remote)?;
    settings = settings.sanitized();
    if settings.remote.enabled && !settings.remote.password_set() {
        settings.remote.enabled = false;
    }
    store_settings(app, revision, settings)?;
    crate::audit::record(
        "remote_settings",
        json!({
            "enabled": current_settings(app).remote.enabled,
            "bind": current_settings(app).remote.bind,
            "port": current_settings(app).remote.port,
        }),
    );
    apply(app);
    Ok(status(app))
}

pub fn set_enabled(app: &AppHandle, enabled: bool) -> Result<RemoteStatus, ErrorEnvelope> {
    save(app, |remote| {
        if enabled && !remote.password_set() {
            return Err(invalid("Set a password before turning remote access on."));
        }
        remote.enabled = enabled;
        Ok(())
    })
}

pub fn set_bind(
    app: &AppHandle,
    bind: String,
    host: Option<String>,
) -> Result<RemoteStatus, ErrorEnvelope> {
    let server_host = match bind.as_str() {
        REMOTE_BIND_LOCALHOST | REMOTE_BIND_NETWORK => None,
        REMOTE_BIND_SERVER | REMOTE_BIND_PROXY | REMOTE_BIND_SSH => Some(
            bh_config::remote_host(host.as_deref().unwrap_or_default()).ok_or_else(|| {
                invalid("Enter a domain, IPv4 address or IPv6 address without a path or port.")
            })?,
        ),
        _ => return Err(invalid("Choose a supported connection method.")),
    };
    save(app, |remote| {
        if bind == REMOTE_BIND_PROXY && remote.port == 443 {
            return Err(invalid(
                "Choose a different Barry port before using a proxy on port 443.",
            ));
        }
        if let Some(host) = server_host {
            remote.host = host;
        }
        remote.bind = bind;
        Ok(())
    })
}

pub fn set_port(app: &AppHandle, port: u16) -> Result<RemoteStatus, ErrorEnvelope> {
    if port < 1024 && port != 443 {
        return Err(invalid("Use 443 or a port between 1024 and 65535."));
    }
    save(app, |remote| {
        if port == 443 && remote.bind == REMOTE_BIND_PROXY {
            return Err(invalid("Keep port 443 available for the reverse proxy."));
        }
        remote.port = port;
        Ok(())
    })
}

pub fn set_username(app: &AppHandle, username: String) -> Result<RemoteStatus, ErrorEnvelope> {
    let username = validate_username(&username).map_err(|message| invalid(&message))?;
    let _ = save(app, |remote| {
        remote.username.clone_from(&username);
        Ok(())
    })?;
    revoke_sessions_internal(app)?;
    Ok(status(app))
}

pub fn set_password(
    app: &AppHandle,
    password: Option<String>,
    generate: bool,
) -> Result<RemoteStatus, ErrorEnvelope> {
    let settings = current_settings(app).remote;
    let secret = if generate {
        auth::generate_password()
    } else {
        password.unwrap_or_default()
    };
    validate_password(&secret, &settings.username).map_err(|message| invalid(&message))?;
    let hash = hash_password(&secret).map_err(|message| invalid(&message))?;
    let _ = save(app, |remote| {
        remote.password_hash = hash;
        Ok(())
    })?;
    revoke_sessions_internal(app)?;
    Ok(status(app))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedPassword {
    pub password: String,
    pub status: RemoteStatus,
}

pub fn generate_password_for(app: &AppHandle) -> Result<GeneratedPassword, ErrorEnvelope> {
    let secret = auth::generate_password();
    let updated = set_password(app, Some(secret.clone()), false)?;
    Ok(GeneratedPassword {
        password: secret,
        status: updated,
    })
}

fn revoke_sessions_internal(app: &AppHandle) -> Result<(), ErrorEnvelope> {
    let manager = manager(app);
    manager.auth().revoke_sessions().map_err(|_| invalid("Sessions were cleared in memory, but saved sessions could not be removed. Check file permissions and retry."))
}

pub fn revoke_sessions(app: &AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    revoke_sessions_internal(app)?;
    Ok(status(app))
}

pub fn new_pairing(app: &AppHandle, address: Option<String>) -> Result<PairingLink, ErrorEnvelope> {
    let current = status(app);
    if !current.running {
        return Err(invalid(
            "Turn remote access on before creating a pairing link.",
        ));
    }
    let base = match address {
        Some(url) if current.addresses.contains(&url) || url == current.url => url,
        Some(_) => return Err(invalid("Choose an available network address.")),
        None => current.network_url.clone().unwrap_or(current.url),
    };
    let auth = manager(app).auth();
    let token = auth
        .create_pairing()
        .ok_or_else(|| invalid("Could not generate a pairing link. Please retry."))?;
    let url = format!("{base}#pair={}", urlencoding::encode(&token));
    let qr = qr_svg(&url);
    Ok(PairingLink {
        id: auth::hash_token(&token),
        token,
        url,
        qr_svg: qr,
        expires_in_secs: Auth::pairing_ttl_secs(),
    })
}

#[allow(clippy::unnecessary_wraps)]
pub fn clear_pairing(app: &AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    let manager = manager(app);
    manager.auth().clear_pairing();
    Ok(status(app))
}

fn active_root(app: &AppHandle) -> Option<Vec<u8>> {
    manager(app)
        .server
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|running| running.root.clone())
}

#[cfg(windows)]
fn windows_trust(root: &[u8], change: Option<bool>) -> std::io::Result<bool> {
    let mut store = schannel::cert_store::CertStore::open_current_user("Root")?;
    certificate_trust(&mut store, root, change)
}

#[cfg(windows)]
fn certificate_trust(
    store: &mut schannel::cert_store::CertStore,
    root: &[u8],
    change: Option<bool>,
) -> std::io::Result<bool> {
    use schannel::{cert_context::CertContext, cert_store::CertAdd};
    let existing = store.certs().find(|cert| cert.to_der() == root);
    match (change, existing) {
        (Some(true), None) => {
            store.add_cert(&CertContext::new(root)?, CertAdd::New)?;
        }
        (Some(false), Some(cert)) => cert.delete()?,
        (_, found) => return Ok(found.is_some()),
    }
    Ok(store.certs().any(|cert| cert.to_der() == root))
}

#[cfg(not(windows))]
fn windows_trust(_: &[u8], _: Option<bool>) -> std::io::Result<bool> {
    Err(std::io::Error::other(
        "Windows certificate management is unavailable.",
    ))
}

#[tauri::command(async)]
pub fn remote_status(app: AppHandle) -> RemoteStatus {
    let mut current = status(&app);
    if let Some(root) = active_root(&app) {
        current.trusted = windows_trust(&root, None).ok();
    }
    current
}

#[tauri::command]
pub async fn remote_certificate(
    app: AppHandle,
    action: String,
    fingerprint: String,
) -> Result<RemoteStatus, ErrorEnvelope> {
    let root = active_root(&app)
        .filter(|root| server::Identity::digest(root) == fingerprint)
        .ok_or_else(|| {
            invalid("The HTTPS certificate changed. Refresh the Remote panel and try again.")
        })?;
    if action == "export" {
        let file = rfd::AsyncFileDialog::new()
            .set_file_name("Barry-Harness-Remote.crt")
            .add_filter("Public root certificate", &["crt"])
            .save_file()
            .await
            .ok_or_else(|| invalid("Certificate export cancelled."))?;
        let mut output = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(file.path())
            .await
            .map_err(|_| invalid("Choose a new certificate file in a writable folder."))?;
        tokio::io::AsyncWriteExt::write_all(&mut output, &root)
            .await
            .map_err(|_| invalid("Could not export the public certificate."))?;
        output
            .sync_all()
            .await
            .map_err(|_| invalid("Could not save the public certificate."))?;
    } else {
        let (install, title) = match action.as_str() {
            "install" => (true, "Trust this Barry root certificate?"),
            "remove" => (false, "Remove trust for this Barry root certificate?"),
            _ => return Err(invalid("Unknown certificate action.")),
        };
        let answer = rfd::AsyncMessageDialog::new()
            .set_title(title)
            .set_description(format!("This changes Trusted Root Certification Authorities for your Windows account and affects browsers and other applications. It does not change trust on other devices.\n\nBarry Harness Remote root SHA-256\n{fingerprint}"))
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show().await;
        if answer != rfd::MessageDialogResult::Yes {
            return Err(invalid("Certificate change cancelled."));
        }
        if active_root(&app).as_ref() != Some(&root) {
            return Err(invalid(
                "The certificate changed. Refresh the Remote panel.",
            ));
        }
        let trusted = tokio::task::spawn_blocking(move || windows_trust(&root, Some(install)))
            .await
            .map_err(|_| invalid("Could not access the Windows certificate store."))?
            .map_err(|error| {
                invalid(&format!(
                    "Windows could not update certificate trust: {error}"
                ))
            })?;
        if trusted != install {
            return Err(invalid("Windows did not confirm the certificate change."));
        }
    }
    Ok(remote_status(app))
}

#[tauri::command(async)]
pub fn remote_set_enabled(app: AppHandle, enabled: bool) -> Result<RemoteStatus, ErrorEnvelope> {
    set_enabled(&app, enabled)
}

#[tauri::command(async)]
pub fn remote_set_bind(
    app: AppHandle,
    bind: String,
    host: Option<String>,
) -> Result<RemoteStatus, ErrorEnvelope> {
    set_bind(&app, bind, host)
}

#[tauri::command(async)]
pub fn remote_set_port(app: AppHandle, port: u16) -> Result<RemoteStatus, ErrorEnvelope> {
    set_port(&app, port)
}

#[tauri::command(async)]
pub fn remote_set_username(
    app: AppHandle,
    username: String,
) -> Result<RemoteStatus, ErrorEnvelope> {
    set_username(&app, username)
}

#[tauri::command(async)]
pub fn remote_set_password(
    app: AppHandle,
    password: Option<String>,
    generate: bool,
) -> Result<GeneratedPassword, ErrorEnvelope> {
    if generate {
        return generate_password_for(&app);
    }
    let secret = password.unwrap_or_default();
    let updated = set_password(&app, Some(secret.clone()), false)?;
    Ok(GeneratedPassword {
        password: secret,
        status: updated,
    })
}

#[tauri::command(async)]
pub fn remote_generate_password(app: AppHandle) -> Result<GeneratedPassword, ErrorEnvelope> {
    generate_password_for(&app)
}

#[tauri::command(async)]
pub fn remote_revoke_sessions(app: AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    revoke_sessions(&app)
}

#[tauri::command(async)]
pub fn remote_new_pairing(
    app: AppHandle,
    address: Option<String>,
) -> Result<PairingLink, ErrorEnvelope> {
    new_pairing(&app, address)
}

#[tauri::command(async)]
pub fn remote_clear_pairing(app: AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    clear_pairing(&app)
}

#[cfg(test)]
mod tests {
    use super::{SocketAddr, listen, qr_svg};

    #[test]
    fn the_pairing_link_becomes_a_scannable_svg_code() {
        let svg = qr_svg("https://192.168.1.20:4891/?pair=abc");
        assert!(svg.starts_with("<svg"));
        assert!(svg.ends_with("</svg>"));
        assert!(svg.contains("viewBox"));
    }

    #[test]
    fn dual_stack_accepts_both_loopback_families() {
        let listener = super::bind_listener("[::]:0".parse().unwrap()).unwrap();
        let port = listener.local_addr().unwrap().port();
        for host in ["127.0.0.1", "::1"] {
            let peer = SocketAddr::new(host.parse().unwrap(), port);
            let _connection =
                std::net::TcpStream::connect_timeout(&peer, std::time::Duration::from_secs(3))
                    .unwrap();
            let (_, source) = listener.accept().unwrap();
            assert!(source.ip().to_canonical().is_loopback());
        }
    }

    #[test]
    fn a_port_in_use_is_reported_and_a_released_one_is_taken_again() {
        let first = listen(SocketAddr::from(([127, 0, 0, 1], 0)), false).unwrap();
        let address = first.local_addr().unwrap();
        assert!(listen(address, false).is_err());
        let release = std::thread::spawn(move || {
            std::thread::sleep(super::REBIND_WAIT * 2);
            drop(first);
        });
        assert!(listen(address, true).is_ok());
        release.join().unwrap();
    }
}
