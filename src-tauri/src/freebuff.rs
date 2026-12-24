use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use bh_types::ipc::ErrorEnvelope;
use tauri::{Manager, State};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::Mutex,
    time::{sleep, timeout},
};

use crate::{
    commands::AppState,
    providers::{self, ProviderInfo, settings_error},
};

static ROUTER: Mutex<Option<Child>> = Mutex::const_new(None);
const BUN: &str = "node_modules/@oven/bun-windows-x64/bin/bun.exe";
const SERVER: &str = "node_modules/freebuff2api/router/server.ts";
const CLI: &str = "node_modules/freebuff/index.js";
const ADDRESS: &str = "127.0.0.1:8787";

pub fn stop() {
    if let Ok(mut router) = ROUTER.try_lock() {
        router.take();
    }
}

fn node() -> Result<PathBuf, ErrorEnvelope> {
    let path = std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("node.exe"))
            .find(|p| p.is_file())
    });
    path.ok_or_else(|| settings_error("Install Node.js with npm, restart Barry and try again."))
}

fn command(program: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(dir)
        .kill_on_drop(true)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for name in [
        "SystemRoot",
        "WINDIR",
        "PATH",
        "PATHEXT",
        "TEMP",
        "TMP",
        "APPDATA",
        "LOCALAPPDATA",
        "USERPROFILE",
        "COMSPEC",
        "HOMEDRIVE",
        "HOMEPATH",
        "ProgramFiles",
    ] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    bh_process::quiet(&mut cmd);
    cmd
}

async fn run(cmd: &mut Command, failure: &str) -> Result<(), ErrorEnvelope> {
    match timeout(Duration::from_secs(300), cmd.status()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        _ => Err(settings_error(failure)),
    }
}

fn login_url(line: &str) -> Option<reqwest::Url> {
    let start = line.find("https://")?;
    let raw = line[start..]
        .split(|ch: char| ch.is_control() || ch.is_whitespace())
        .next()?;
    let url = reqwest::Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && matches!(url.host_str(), Some("freebuff.com" | "www.freebuff.com"))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "/login" | "/login/"))
    .then_some(url)
}

async fn sign_in(dir: &Path, home: &Path) -> Result<(), ErrorEnvelope> {
    let failure =
        || settings_error("Freebuff sign-in failed. Check your connection and try again.");
    let mut child = command(&node()?, dir)
        .env("HOME", home)
        .arg(CLI)
        .arg("login")
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| failure())?;
    let mut lines = BufReader::new(child.stdout.take().ok_or_else(failure)?).lines();
    let url = timeout(Duration::from_secs(90), async {
        while let Some(line) = lines.next_line().await.map_err(|_| failure())? {
            if let Some(url) = login_url(&line) {
                return Ok(url);
            }
        }
        Err(failure())
    })
    .await
    .map_err(|_| failure())??;
    open::that_detached(url.as_str()).map_err(|_| {
        settings_error("Cannot open your browser. Run npx.cmd freebuff login in PowerShell.")
    })?;
    let status = timeout(Duration::from_secs(300), async {
        while lines.next_line().await?.is_some() {}
        child.wait().await
    })
    .await
    .map_err(|_| settings_error("Freebuff sign-in timed out. Connect again to retry."))?
    .map_err(|_| failure())?;
    if !status.success() {
        return Err(failure());
    }
    Ok(())
}

async fn prepare(dir: &Path, home: &Path) -> Result<(), ErrorEnvelope> {
    if ![BUN, SERVER, CLI]
        .iter()
        .all(|file| dir.join(file).is_file())
    {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|_| settings_error("Cannot create the Freebuff installation folder."))?;
        let node = node()?;
        let npm = node
            .with_file_name("node_modules")
            .join("npm/bin/npm-cli.js");
        run(
            command(&node, dir)
                .arg(npm)
                .arg("install")
                .arg("--prefix")
                .arg(dir)
                .args([
                    "--ignore-scripts",
                    "--no-audit",
                    "--no-fund",
                    "--no-save",
                    "freebuff@0.2.39",
                    "freebuff2api@1.0.3",
                    "@oven/bun-windows-x64@1.4.5",
                ]),
            "Freebuff installation failed. Check Node.js, npm and your network connection.",
        )
        .await?;
    }
    if !home.join(".config/manicode/credentials.json").is_file() {
        sign_in(dir, home).await?;
    }
    Ok(())
}

async fn start(dir: &Path, home: &Path, key: &str) -> Result<Child, ErrorEnvelope> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| settings_error("Cannot initialize the router health check."))?;
    let mut child = command(&dir.join(BUN), dir)
        .args(["--no-env-file", "-e", include_str!("freebuff-router.js")])
        .stdin(Stdio::piped())
        .env("HOME", home)
        .env("ROUTER_KEY", key)
        .spawn()
        .map_err(|_| {
            settings_error("Cannot start Freebuff2API. Check your Windows x64 installation.")
        })?;
    for _ in 0..40 {
        sleep(Duration::from_millis(250)).await;
        if !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        if let Ok(response) = client.get("http://127.0.0.1:8787/health").send().await
            && response.status().is_success()
            && let Ok(health) = response.json::<serde_json::Value>().await
            && health["tokens"].as_u64().is_some_and(|n| n > 0)
            && matches!(child.try_wait(), Ok(None))
        {
            return Ok(child);
        }
    }
    Err(settings_error(
        "Freebuff2API could not load a session. Run npx.cmd freebuff login in PowerShell, then reconnect.",
    ))
}

fn paths(app: &tauri::AppHandle) -> Result<(PathBuf, PathBuf), ErrorEnvelope> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|_| settings_error("Cannot locate Barry's data folder."))?
        .join("freebuff/1.0.3");
    let home = app
        .path()
        .home_dir()
        .map_err(|_| settings_error("Cannot locate your Freebuff profile."))?;
    Ok((dir, home))
}

fn managed_key(state: &AppState) -> Option<String> {
    let settings = state.settings();
    if !providers::is_listed(&settings, "freebuff", Some(providers::KeySource::Stored))
        || settings
            .custom_providers
            .iter()
            .any(|spec| spec.id == "freebuff")
    {
        return None;
    }
    let saved = state.store().get_compat("freebuff").ok()??;
    let spec = bh_compat::presets::find("freebuff")?;
    match bh_compat::key_for(&spec, Some(&saved)) {
        bh_compat::KeyState::Usable(key) if key.starts_with("barry-freebuff-") => Some(key),
        _ => None,
    }
}

pub fn restore(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let Ok(mut router) = ROUTER.try_lock() else {
            return;
        };
        let Some(key) = managed_key(&state) else {
            return;
        };
        let Ok((dir, home)) = paths(&app) else { return };
        if router.is_some() || tokio::net::TcpStream::connect(ADDRESS).await.is_ok() {
            return;
        }
        match start(&dir, &home, &key).await {
            Ok(child) => {
                if managed_key(&state).as_ref() == Some(&key) {
                    *router = Some(child);
                    state.catalog().invalidate("freebuff");
                }
            }
            Err(error) => tracing::warn!("{}", error.message),
        }
    });
}

#[tauri::command]
pub async fn freebuff_connect(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<ProviderInfo>, ErrorEnvelope> {
    let mut router = ROUTER
        .try_lock()
        .map_err(|_| settings_error("Freebuff setup is already running."))?;
    let id = "freebuff".to_owned();
    if state
        .settings()
        .custom_providers
        .iter()
        .any(|spec| spec.id == id)
    {
        return Err(settings_error(
            "Rename the existing custom Freebuff provider before setup.",
        ));
    }
    if let Some(mut previous) = router.take() {
        previous
            .kill()
            .await
            .map_err(|_| settings_error("Cannot stop the previous Freebuff router."))?;
    }
    if tokio::net::TcpStream::connect(ADDRESS).await.is_ok() {
        return Err(settings_error(
            "Port 8787 is already in use. Stop the other router or enter its key manually.",
        ));
    }
    let (dir, home) = paths(&app)?;
    prepare(&dir, &home).await?;
    let key = format!(
        "barry-freebuff-{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    );
    let child = start(&dir, &home, &key).await?;
    crate::account::credential_set(state.clone(), id.clone(), key)?;
    *router = Some(child);
    providers::provider_enable(state, id, true)
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_only_freebuff_login_links() {
        let line = "\x1b[36mhttps://freebuff.com/login?from=cli\x1b[0m";
        assert_eq!(super::login_url(line).unwrap().query(), Some("from=cli"));
        for invalid in [
            "http://freebuff.com/login",
            "https://freebuff.com.invalid/login",
            "https://freebuff.com/other",
        ] {
            assert!(super::login_url(invalid).is_none());
        }
    }
}
