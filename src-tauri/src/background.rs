use std::{
    ffi::OsStr,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use bh_config::Settings;
use tauri::{
    AppHandle, Emitter, Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

use crate::commands::AppState;

const TRAY: &str = "barry";
const HIDDEN: &str = "--background";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "BarryHarness";
const OLD_TASK: &str = r"BarryHarness\Scheduler";

static EXPLAINED: AtomicBool = AtomicBool::new(false);

pub fn stays_open(settings: &Settings) -> bool {
    settings.close_to_tray || settings.automations_background
}

pub fn asked_to_hide<S: AsRef<OsStr>>(args: impl IntoIterator<Item = S>) -> bool {
    args.into_iter().any(|arg| arg.as_ref() == HIDDEN)
}

pub fn start(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "tray_open", "Open Barry Harness", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray_quit", "Quit", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("Barry Harness")
        .menu(&Menu::with_items(app, &[&open, &quit])?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray_open" => show(app),
            "tray_quit" => quit_app(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    let tray = tray.build(app)?;
    let settings = app.state::<AppState>().settings();
    let stays = stays_open(&settings);
    tray.set_visible(stays)?;
    if !(stays && asked_to_hide(std::env::args_os())) {
        show(app);
    }
    if settings.automations_background {
        std::thread::spawn(|| report(set_sign_in_start(true)));
    }
    Ok(())
}

pub fn show(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let shown = window
        .show()
        .and_then(|()| window.unminimize())
        .and_then(|()| window.set_focus());
    if let Err(error) = shown {
        tracing::warn!(%error, "the window could not be brought to the front");
    }
}

fn quit_app(app: &AppHandle) {
    show(app);
    let guarded = app
        .state::<AppState>()
        .close_guard_ready
        .load(Ordering::Acquire);
    if !guarded || app.emit("app-close-requested", ()).is_err() {
        app.exit(0);
    }
}

pub fn hides_on_close(window: &tauri::Window) -> bool {
    if !stays_open(&window.state::<AppState>().settings()) {
        return false;
    }
    if let Err(error) = window.hide() {
        tracing::warn!(%error, "the window could not be hidden");
        return false;
    }
    if !EXPLAINED.swap(true, Ordering::AcqRel) {
        crate::notifications::notify(
            window.app_handle().clone(),
            "Barry is still running".to_owned(),
            "Click its icon next to the clock to open it again, or right-click to quit.".to_owned(),
            false,
        );
    }
    true
}

pub fn settings_changed(app: &AppHandle, before: &Settings, after: &Settings) {
    if stays_open(before) != stays_open(after)
        && let Some(tray) = app.tray_by_id(TRAY)
        && let Err(error) = tray.set_visible(stays_open(after))
    {
        tracing::warn!(%error, "the tray icon could not be changed");
    }
    if before.automations_background != after.automations_background {
        let install = after.automations_background;
        std::thread::spawn(move || report(set_sign_in_start(install)));
    }
}

fn report(result: Result<(), String>) {
    if let Err(error) = result {
        tracing::warn!(%error, "starting Barry at sign-in could not be changed");
    }
}

fn sign_in_arguments(executable: &Path, install: bool) -> Vec<String> {
    let mut args: Vec<String> = if install {
        vec!["add".to_owned()]
    } else {
        vec!["delete".to_owned()]
    };
    args.extend([RUN_KEY.to_owned(), "/v".to_owned(), RUN_NAME.to_owned()]);
    if install {
        args.extend([
            "/t".to_owned(),
            "REG_SZ".to_owned(),
            "/d".to_owned(),
            format!("\"{}\" {HIDDEN}", executable.display()),
        ]);
    }
    args.push("/f".to_owned());
    args
}

fn quiet_run(program: &str, args: &[String]) -> Result<(), String> {
    let mut command = std::process::Command::new(program);
    bh_process::quiet_std(&mut command);
    let output = command
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

fn set_sign_in_start(install: bool) -> Result<(), String> {
    let old = ["/Delete", "/TN", OLD_TASK, "/F"].map(str::to_owned);
    if quiet_run("schtasks.exe", &old).is_ok() {
        tracing::info!("the old sign-in task was removed");
    }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    quiet_run("reg.exe", &sign_in_arguments(&executable, install))
}

#[cfg(test)]
mod tests {
    use super::{asked_to_hide, sign_in_arguments, stays_open};

    #[test]
    fn the_app_stays_open_for_either_setting() {
        let mut settings = bh_config::Settings::default();
        assert!(!stays_open(&settings));
        settings.close_to_tray = true;
        assert!(stays_open(&settings));
        settings.close_to_tray = false;
        settings.automations_background = true;
        assert!(stays_open(&settings));
    }

    #[test]
    fn sign_in_starts_this_program_hidden() {
        let program = std::path::Path::new(r"C:\Program Files\Barry\barry.exe");
        let install = sign_in_arguments(program, true);
        assert_eq!(install[0], "add");
        assert!(
            install.contains(&r#""C:\Program Files\Barry\barry.exe" --background"#.to_owned()),
            "{install:?}"
        );
        let remove = sign_in_arguments(program, false);
        assert_eq!(remove[0], "delete");
        assert!(!remove.contains(&"/d".to_owned()));
        assert!(asked_to_hide(["barry.exe", "--background"]));
        assert!(!asked_to_hide(["barry.exe"]));
    }
}
