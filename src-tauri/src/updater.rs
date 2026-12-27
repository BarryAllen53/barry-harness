#![allow(clippy::needless_pass_by_value)]

use std::{
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use bh_types::{ErrorCode, ipc::ErrorEnvelope};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::commands::AppState;

const STARTUP_DELAY: Duration = Duration::from_secs(8);
const MIN_PROGRESS_STEP: u64 = 128 * 1024;
const PROGRESS_STEPS: u64 = 100;
const CORRELATION_ID: &str = "updater";
const UNINSTALLER: &str = "uninstall.exe";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub version: String,
    pub notes: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        notes: Option<String>,
    },
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateStatus {
    pub current_version: String,
    #[serde(flatten)]
    pub phase: Phase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Busy,
    NothingToInstall,
}

#[derive(Debug, Default)]
enum Activity {
    #[default]
    Idle,
    Checking,
    Downloading(Progress),
}

#[derive(Debug, Default)]
pub struct Tracker {
    activity: Activity,
    offer: Option<Offer>,
    checked: bool,
}

impl Tracker {
    pub fn phase(&self) -> Phase {
        match (&self.activity, &self.offer) {
            (Activity::Checking, _) => Phase::Checking,
            (Activity::Downloading(progress), Some(offer)) => Phase::Downloading {
                version: offer.version.clone(),
                downloaded: progress.downloaded,
                total: progress.total,
            },
            (_, Some(offer)) => Phase::Available {
                version: offer.version.clone(),
                notes: offer.notes.clone(),
            },
            (_, None) if self.checked => Phase::UpToDate,
            (_, None) => Phase::Idle,
        }
    }

    pub fn begin_check(&mut self) -> bool {
        if !matches!(self.activity, Activity::Idle) {
            return false;
        }
        self.activity = Activity::Checking;
        true
    }

    pub fn finish_check(&mut self, offer: Option<Offer>) {
        self.activity = Activity::Idle;
        self.offer = offer;
        self.checked = true;
    }

    pub fn fail_check(&mut self) {
        self.activity = Activity::Idle;
    }

    pub fn begin_install(&mut self) -> Result<Offer, Refusal> {
        if !matches!(self.activity, Activity::Idle) {
            return Err(Refusal::Busy);
        }
        let offer = self.offer.clone().ok_or(Refusal::NothingToInstall)?;
        self.activity = Activity::Downloading(Progress {
            downloaded: 0,
            total: None,
        });
        Ok(offer)
    }

    pub fn record_progress(&mut self, progress: Progress) {
        if matches!(self.activity, Activity::Downloading(_)) {
            self.activity = Activity::Downloading(progress);
        }
    }

    pub fn fail_install(&mut self) {
        self.activity = Activity::Idle;
    }
}

#[derive(Debug, Default)]
pub struct ProgressGate {
    last_emitted: Option<u64>,
}

impl ProgressGate {
    pub fn admit(&mut self, progress: Progress) -> bool {
        let step = progress
            .total
            .map_or(MIN_PROGRESS_STEP, |total| total / PROGRESS_STEPS)
            .max(MIN_PROGRESS_STEP);
        let admitted = self
            .last_emitted
            .is_none_or(|last| progress.downloaded.saturating_sub(last) >= step);
        if admitted {
            self.last_emitted = Some(progress.downloaded);
        }
        admitted
    }
}

#[derive(Default)]
pub struct Updates {
    tracker: Mutex<Tracker>,
    pending: Mutex<Option<Update>>,
}

impl Updates {
    fn tracker(&self) -> MutexGuard<'_, Tracker> {
        self.tracker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> MutexGuard<'_, Option<Update>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn status(app: &AppHandle, updates: &Updates) -> UpdateStatus {
    UpdateStatus {
        current_version: app.package_info().version.to_string(),
        phase: updates.tracker().phase(),
    }
}

fn envelope(code: ErrorCode, message: &str, retryable: bool) -> ErrorEnvelope {
    ErrorEnvelope {
        code,
        message: message.to_owned(),
        retryable,
        user_action: None,
        request_id: None,
        correlation_id: CORRELATION_ID.to_owned(),
    }
}

fn failure(error: &tauri_plugin_updater::Error, action: &str) -> ErrorEnvelope {
    tracing::warn!(%error, action, "the updater failed");
    match error {
        tauri_plugin_updater::Error::ReleaseNotFound => envelope(
            ErrorCode::NetworkUnreachable,
            "No update information is available yet.",
            true,
        ),
        tauri_plugin_updater::Error::Reqwest(_) | tauri_plugin_updater::Error::Network(_) => {
            envelope(
                ErrorCode::NetworkUnreachable,
                "Barry could not reach the update server. Check the network connection and try again.",
                true,
            )
        }
        tauri_plugin_updater::Error::Minisign(_)
        | tauri_plugin_updater::Error::Base64(_)
        | tauri_plugin_updater::Error::SignatureUtf8(_) => envelope(
            ErrorCode::Internal,
            "The downloaded update could not be verified, so it was not installed.",
            false,
        ),
        _ => envelope(
            ErrorCode::Internal,
            "The update could not be installed. Try again later.",
            false,
        ),
    }
}

fn refusal(reason: Refusal) -> ErrorEnvelope {
    match reason {
        Refusal::Busy => envelope(
            ErrorCode::InvalidRequest,
            "An update is already being checked or downloaded.",
            true,
        ),
        Refusal::NothingToInstall => envelope(
            ErrorCode::InvalidRequest,
            "There is no update to install. Check for updates first.",
            false,
        ),
    }
}

fn beside_uninstaller(directory: &Path) -> bool {
    directory.join(UNINSTALLER).is_file()
}

fn installed() -> bool {
    std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .is_some_and(beside_uninstaller)
}

fn unmanaged() -> ErrorEnvelope {
    envelope(
        ErrorCode::InvalidRequest,
        "This copy of Barry was not set up with the installer, so it can't update itself.",
        false,
    )
}

fn turn_running() -> ErrorEnvelope {
    envelope(
        ErrorCode::InvalidRequest,
        "A response is still being written. Wait for it to finish or stop it, then install the update.",
        true,
    )
}

async fn check(app: &AppHandle, updates: &Updates) -> Result<UpdateStatus, ErrorEnvelope> {
    if !installed() {
        return Err(unmanaged());
    }
    if !updates.tracker().begin_check() {
        return Ok(status(app, updates));
    }
    let outcome = match app.updater() {
        Ok(client) => client.check().await,
        Err(error) => Err(error),
    };
    match outcome {
        Ok(found) => {
            let offer = found.as_ref().map(|update| Offer {
                version: update.version.clone(),
                notes: update.body.clone(),
            });
            *updates.pending() = found;
            updates.tracker().finish_check(offer.clone());
            if let Some(offer) = offer {
                tracing::info!(version = %offer.version, "an update is available");
                if let Err(error) = app.emit("update-available", offer) {
                    tracing::warn!(%error, "the update notice could not be sent");
                }
            }
            Ok(status(app, updates))
        }
        Err(error) => {
            updates.tracker().fail_check();
            Err(failure(&error, "check"))
        }
    }
}

pub fn spawn_startup_check(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(STARTUP_DELAY).await;
        let state = app.state::<AppState>();
        if !installed() || !state.settings().auto_check_updates {
            return;
        }
        let updates = app.state::<Updates>();
        if let Err(error) = check(&app, &updates).await {
            tracing::info!(
                code = error.code.as_str(),
                "the startup update check failed"
            );
        }
    });
}

#[tauri::command(async)]
pub fn update_status(app: AppHandle, updates: State<'_, Updates>) -> UpdateStatus {
    status(&app, &updates)
}

#[tauri::command]
pub async fn update_check(
    app: AppHandle,
    updates: State<'_, Updates>,
) -> Result<UpdateStatus, ErrorEnvelope> {
    check(&app, &updates).await
}

#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    state: State<'_, AppState>,
    updates: State<'_, Updates>,
) -> Result<(), ErrorEnvelope> {
    if !installed() {
        return Err(unmanaged());
    }
    if state.turn_running() {
        return Err(turn_running());
    }
    updates.tracker().begin_install().map_err(refusal)?;
    let Some(release) = updates.pending().clone() else {
        updates.tracker().fail_install();
        return Err(refusal(Refusal::NothingToInstall));
    };
    let outcome = download_and_install(&app, &state, &updates, &release).await;
    if outcome.is_err() {
        updates.tracker().fail_install();
    }
    outcome
}

async fn download_and_install(
    app: &AppHandle,
    state: &AppState,
    updates: &Updates,
    release: &Update,
) -> Result<(), ErrorEnvelope> {
    let mut downloaded = 0_u64;
    let mut gate = ProgressGate::default();
    let bytes = release
        .download(
            |chunk, total| {
                downloaded = downloaded.saturating_add(chunk as u64);
                let progress = Progress { downloaded, total };
                updates.tracker().record_progress(progress);
                if gate.admit(progress) {
                    emit_progress(app, progress);
                }
            },
            || {},
        )
        .await
        .map_err(|error| failure(&error, "download"))?;
    emit_progress(
        app,
        Progress {
            downloaded: bytes.len() as u64,
            total: Some(bytes.len() as u64),
        },
    );
    state.set_installing(true);
    if state.turn_running() {
        state.set_installing(false);
        return Err(turn_running());
    }
    state.tasks().shutdown(crate::commands::CLOSE_WAIT).await;
    tracing::info!(version = %release.version, "installing the update");
    release.install(&bytes).map_err(|error| {
        state.tasks().resume();
        state.set_installing(false);
        failure(&error, "install")
    })
}

fn emit_progress(app: &AppHandle, progress: Progress) {
    if let Err(error) = app.emit("update-progress", progress) {
        tracing::warn!(%error, "the update progress could not be sent");
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Offer, Phase, Progress, ProgressGate, Refusal, Tracker, UpdateStatus, beside_uninstaller,
    };
    use crate::test_dir::TestDir;

    fn offer(version: &str) -> Offer {
        Offer {
            version: version.to_owned(),
            notes: Some("Notes".to_owned()),
        }
    }

    fn progress(downloaded: u64, total: Option<u64>) -> Progress {
        Progress { downloaded, total }
    }

    #[test]
    fn a_new_tracker_is_idle() {
        assert_eq!(Tracker::default().phase(), Phase::Idle);
    }

    #[test]
    fn a_check_with_no_update_reports_up_to_date() {
        let mut tracker = Tracker::default();
        assert!(tracker.begin_check());
        assert_eq!(tracker.phase(), Phase::Checking);
        tracker.finish_check(None);
        assert_eq!(tracker.phase(), Phase::UpToDate);
    }

    #[test]
    fn a_check_with_an_update_reports_it_available() {
        let mut tracker = Tracker::default();
        assert!(tracker.begin_check());
        tracker.finish_check(Some(offer("0.4.0")));
        assert_eq!(
            tracker.phase(),
            Phase::Available {
                version: "0.4.0".to_owned(),
                notes: Some("Notes".to_owned()),
            }
        );
    }

    #[test]
    fn a_second_check_is_refused_while_one_runs() {
        let mut tracker = Tracker::default();
        assert!(tracker.begin_check());
        assert!(!tracker.begin_check());
    }

    #[test]
    fn a_failed_check_keeps_an_earlier_offer() {
        let mut tracker = Tracker::default();
        tracker.begin_check();
        tracker.finish_check(Some(offer("0.4.0")));
        tracker.begin_check();
        tracker.fail_check();
        assert!(matches!(tracker.phase(), Phase::Available { .. }));
    }

    #[test]
    fn a_later_check_without_an_update_clears_the_offer() {
        let mut tracker = Tracker::default();
        tracker.begin_check();
        tracker.finish_check(Some(offer("0.4.0")));
        tracker.begin_check();
        tracker.finish_check(None);
        assert_eq!(tracker.phase(), Phase::UpToDate);
    }

    #[test]
    fn an_install_needs_an_offer() {
        let mut tracker = Tracker::default();
        assert_eq!(tracker.begin_install(), Err(Refusal::NothingToInstall));
    }

    #[test]
    fn an_install_is_refused_while_checking() {
        let mut tracker = Tracker::default();
        tracker.begin_check();
        assert_eq!(tracker.begin_install(), Err(Refusal::Busy));
    }

    #[test]
    fn a_check_is_refused_while_downloading() {
        let mut tracker = Tracker::default();
        tracker.begin_check();
        tracker.finish_check(Some(offer("0.4.0")));
        assert_eq!(tracker.begin_install(), Ok(offer("0.4.0")));
        assert!(!tracker.begin_check());
        assert_eq!(tracker.begin_install(), Err(Refusal::Busy));
    }

    #[test]
    fn downloading_reports_progress_and_a_failure_returns_to_available() {
        let mut tracker = Tracker::default();
        tracker.begin_check();
        tracker.finish_check(Some(offer("0.4.0")));
        tracker.begin_install().unwrap();
        tracker.record_progress(progress(512, Some(1024)));
        assert_eq!(
            tracker.phase(),
            Phase::Downloading {
                version: "0.4.0".to_owned(),
                downloaded: 512,
                total: Some(1024),
            }
        );
        tracker.fail_install();
        assert!(matches!(tracker.phase(), Phase::Available { .. }));
        assert!(tracker.begin_install().is_ok());
    }

    #[test]
    fn progress_outside_a_download_is_ignored() {
        let mut tracker = Tracker::default();
        tracker.record_progress(progress(10, None));
        assert_eq!(tracker.phase(), Phase::Idle);
    }

    #[test]
    fn the_gate_admits_the_first_chunk_and_then_only_real_steps() {
        let mut gate = ProgressGate::default();
        let total = Some(100 * 1024 * 1024);
        assert!(gate.admit(progress(16_384, total)));
        assert!(!gate.admit(progress(32_768, total)));
        assert!(gate.admit(progress(16_384 + 1_048_576, total)));
    }

    #[test]
    fn the_gate_uses_a_minimum_step_when_the_size_is_unknown() {
        let mut gate = ProgressGate::default();
        assert!(gate.admit(progress(1, None)));
        assert!(!gate.admit(progress(1000, None)));
        assert!(gate.admit(progress(1 + 128 * 1024, None)));
    }

    #[test]
    fn the_status_flattens_the_phase_beside_the_current_version() {
        let status = UpdateStatus {
            current_version: "0.3.0".to_owned(),
            phase: Phase::Downloading {
                version: "0.4.0".to_owned(),
                downloaded: 5,
                total: None,
            },
        };
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            serde_json::json!({
                "current_version": "0.3.0",
                "phase": "downloading",
                "version": "0.4.0",
                "downloaded": 5,
                "total": null,
            })
        );
        let idle = UpdateStatus {
            current_version: "0.3.0".to_owned(),
            phase: Phase::UpToDate,
        };
        assert_eq!(
            serde_json::to_value(idle).unwrap(),
            serde_json::json!({ "current_version": "0.3.0", "phase": "up_to_date" })
        );
    }

    #[test]
    fn only_a_folder_with_the_uninstaller_counts_as_installed() {
        let directory = TestDir::new("bh-updater");
        let folder = directory.parent().unwrap().to_path_buf();
        assert!(!beside_uninstaller(&folder));
        std::fs::write(folder.join("uninstall.exe"), b"").unwrap();
        assert!(beside_uninstaller(&folder));
        std::fs::remove_file(folder.join("uninstall.exe")).ok();
    }
}
