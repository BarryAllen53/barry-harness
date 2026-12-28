#![allow(clippy::needless_pass_by_value)]

pub mod auth;
mod dispatch;
mod server;

use std::{
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex, PoisonError, RwLock},
};

use auth::{Auth, hash_password, validate_password, validate_username};
use bh_config::{
    REMOTE_BIND_LOCALHOST, REMOTE_BIND_NETWORK, REMOTE_USERNAME_DEFAULT, RemoteSettings,
};
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Listener as _, Manager as _};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::{commands::AppState, errors};
use bh_types::ipc::ErrorEnvelope;

const EVENT_NAMES: [&str; 10] = [
    "agent-message",
    "powershell-event",
    "sessions-changed",
    "tasks-changed",
    "task-finished",
    "update-available",
    "update-progress",
    "models-changed",
    "extensions-changed",
    "menu",
];

struct Running {
    cancel: CancellationToken,
    address: SocketAddr,
}

pub struct RemoteManager {
    auth: Arc<RwLock<Arc<Auth>>>,
    server: Mutex<Option<Running>>,
    events: broadcast::Sender<String>,
}

impl Default for RemoteManager {
    fn default() -> Self {
        let (events, _) = broadcast::channel(512);
        Self {
            auth: Arc::new(RwLock::new(Arc::new(Auth::new(
                REMOTE_USERNAME_DEFAULT.to_owned(),
                String::new(),
            )))),
            server: Mutex::default(),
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
    pub port: u16,
    pub username: String,
    pub password_set: bool,
    pub url: String,
    pub network_url: Option<String>,
    pub session_count: usize,
    pub pairing_ttl_secs: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingLink {
    pub token: String,
    pub url: String,
    pub expires_in_secs: u64,
}

fn manager(app: &AppHandle) -> tauri::State<'_, RemoteManager> {
    app.state::<RemoteManager>()
}

fn invalid(message: &str) -> ErrorEnvelope {
    errors::invalid_request(message, "remote")
}

fn local_network_ip() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(8, 8, 8, 8), 80)).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

fn primary_url(settings: &RemoteSettings, host: Ipv4Addr) -> String {
    format!("http://{host}:{}/", settings.port)
}

pub fn status(app: &AppHandle) -> RemoteStatus {
    let state = app.state::<AppState>();
    let settings = state.settings().remote.clone();
    let manager = manager(app);
    let running = manager
        .server
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|item| item.address);
    let lan = local_network_ip();
    let network_url = if settings.bind == REMOTE_BIND_NETWORK {
        lan.map(|ip| primary_url(&settings, ip))
    } else {
        None
    };
    let host = if settings.bind == REMOTE_BIND_NETWORK {
        lan.unwrap_or(Ipv4Addr::LOCALHOST)
    } else {
        Ipv4Addr::LOCALHOST
    };
    let auth = manager.auth();
    RemoteStatus {
        enabled: settings.enabled,
        running: running.is_some(),
        bind: settings.bind.clone(),
        port: settings.port,
        username: settings.username.clone(),
        password_set: settings.password_set(),
        url: primary_url(&settings, host),
        network_url,
        session_count: auth.session_count(),
        pairing_ttl_secs: Auth::pairing_ttl_secs(),
        error: None,
    }
}

fn current_settings(app: &AppHandle) -> bh_config::Settings {
    app.state::<AppState>().settings()
}

fn store_settings(app: &AppHandle, settings: bh_config::Settings) -> Result<(), ErrorEnvelope> {
    let state = app.state::<AppState>();
    state.replace_settings(settings)?;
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
    manager.set_auth(Auth::new(username, hash));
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

/// Brings the running server in line with the saved remote settings.
pub fn apply(app: &AppHandle) {
    let settings = current_settings(app).remote;
    sync_auth(app);
    let desired = settings.enabled && settings.password_set();
    let address: SocketAddr = match settings.listen_address().parse::<Ipv4Addr>() {
        Ok(ip) => SocketAddr::from((ip, settings.port)),
        Err(_) => return,
    };
    let manager = manager(app);
    let current = manager
        .server
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|running| running.address);
    if !desired {
        stop(app);
        return;
    }
    if current == Some(address) {
        return;
    }
    stop(app);
    let cancel = CancellationToken::new();
    {
        let mut server = manager
            .server
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *server = Some(Running {
            cancel: cancel.clone(),
            address,
        });
    }
    server::spawn_server(app.clone(), address, manager.events.clone(), cancel);
}

/// Registers event forwarding and starts the server when remote access is enabled.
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
    let mut settings = current_settings(app);
    change(&mut settings.remote)?;
    settings = settings.sanitized();
    if settings.remote.enabled && !settings.remote.password_set() {
        settings.remote.enabled = false;
    }
    store_settings(app, settings)?;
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

pub fn set_bind(app: &AppHandle, bind: String) -> Result<RemoteStatus, ErrorEnvelope> {
    if bind != REMOTE_BIND_LOCALHOST && bind != REMOTE_BIND_NETWORK {
        return Err(invalid(
            "Choose localhost or network for the listening address.",
        ));
    }
    save(app, |remote| {
        remote.bind = bind;
        Ok(())
    })
}

pub fn set_port(app: &AppHandle, port: u16) -> Result<RemoteStatus, ErrorEnvelope> {
    if port < 1024 {
        return Err(invalid("Use a port between 1024 and 65535."));
    }
    save(app, |remote| {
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
    revoke_sessions_internal(app);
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
    revoke_sessions_internal(app);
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

fn revoke_sessions_internal(app: &AppHandle) {
    let manager = manager(app);
    manager.auth().revoke_sessions();
}

#[allow(clippy::unnecessary_wraps)]
pub fn revoke_sessions(app: &AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    revoke_sessions_internal(app);
    Ok(status(app))
}

pub fn new_pairing(app: &AppHandle) -> Result<PairingLink, ErrorEnvelope> {
    let current = status(app);
    if !current.running {
        return Err(invalid(
            "Turn remote access on before creating a pairing link.",
        ));
    }
    let auth = manager(app).auth();
    let token = auth
        .create_pairing()
        .ok_or_else(|| invalid("Too many pairing links are active. Try again in a few minutes."))?;
    let base = current.network_url.clone().unwrap_or(current.url);
    let url = format!("{base}?pair={token}");
    Ok(PairingLink {
        token,
        url,
        expires_in_secs: Auth::pairing_ttl_secs(),
    })
}

#[allow(clippy::unnecessary_wraps)]
pub fn clear_pairing(app: &AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    let manager = manager(app);
    manager.auth().clear_pairing();
    Ok(status(app))
}

#[tauri::command(async)]
pub fn remote_status(app: AppHandle) -> RemoteStatus {
    status(&app)
}

#[tauri::command(async)]
pub fn remote_set_enabled(app: AppHandle, enabled: bool) -> Result<RemoteStatus, ErrorEnvelope> {
    set_enabled(&app, enabled)
}

#[tauri::command(async)]
pub fn remote_set_bind(app: AppHandle, bind: String) -> Result<RemoteStatus, ErrorEnvelope> {
    set_bind(&app, bind)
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
pub fn remote_new_pairing(app: AppHandle) -> Result<PairingLink, ErrorEnvelope> {
    new_pairing(&app)
}

#[tauri::command(async)]
pub fn remote_clear_pairing(app: AppHandle) -> Result<RemoteStatus, ErrorEnvelope> {
    clear_pairing(&app)
}
