use tauri_plugin_notification::NotificationExt;

pub const APP_ID: &str = "com.barryharness.desktop";

const DISPLAY_NAME: &str = "Barry Harness";

#[must_use]
pub fn key_path() -> String {
    format!(r"HKCU\Software\Classes\AppUserModelId\{APP_ID}")
}

#[must_use]
pub fn sound_name(sound: bool) -> Option<&'static str> {
    sound.then_some("Default")
}

#[cfg(windows)]
pub fn register_app_id() {
    let key = key_path();
    let icon =
        std::env::current_exe().map_or_else(|_| String::new(), |path| path.display().to_string());
    for (name, value) in [("DisplayName", DISPLAY_NAME.to_owned()), ("IconUri", icon)] {
        if let Err(error) = write_value(&key, name, &value) {
            tracing::warn!(
                %error,
                name,
                "the notification app id was not registered, so Windows may drop toasts"
            );
            return;
        }
    }
}

#[cfg(not(windows))]
pub fn register_app_id() {}

#[cfg(windows)]
fn write_value(key: &str, name: &str, value: &str) -> Result<(), String> {
    let mut command = std::process::Command::new("reg.exe");
    bh_process::quiet_std(&mut command);
    let output = command
        .args(["add", key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"])
        .output()
        .map_err(|error| format!("cannot run reg.exe: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "reg.exe exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
pub fn notify(app: tauri::AppHandle, title: String, body: String, sound: bool) {
    let mut builder = app.notification().builder().title(title).body(body);
    if let Some(name) = sound_name(sound) {
        builder = builder.sound(name);
    }
    if let Err(error) = builder.show() {
        tracing::warn!(%error, "the notification was not shown");
    }
}

#[cfg(test)]
mod tests {
    use super::{APP_ID, key_path, sound_name};

    #[test]
    fn the_registry_key_names_the_app_identifier() {
        assert_eq!(APP_ID, "com.barryharness.desktop");
        assert_eq!(
            key_path(),
            r"HKCU\Software\Classes\AppUserModelId\com.barryharness.desktop"
        );
    }

    #[test]
    fn a_muted_toast_names_no_sound() {
        assert_eq!(sound_name(true), Some("Default"));
        assert_eq!(sound_name(false), None);
    }
}
