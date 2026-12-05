use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(windows))]
use bh_types::ErrorCode;

use crate::guard::ToolError;

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[allow(clippy::unnecessary_wraps)]
pub(crate) fn wrap(program: String, args: Vec<String>) -> Result<(String, Vec<String>), ToolError> {
    if !enabled() {
        return Ok((program, args));
    }
    #[cfg(windows)]
    {
        let helper = if crate::which("gsudo") && helper_works("gsudo") {
            "gsudo"
        } else if crate::which("sudo") && helper_works("sudo") {
            "sudo"
        } else {
            return Ok((program, args));
        };
        let mut wrapped = Vec::with_capacity(args.len() + 1);
        wrapped.push(program);
        wrapped.extend(args);
        Ok((helper.to_owned(), wrapped))
    }
    #[cfg(not(windows))]
    {
        if !crate::which("sudo") {
            return Err(ToolError::new(
                ErrorCode::ToolFailed,
                "administrator mode needs sudo on this system",
            ));
        }
        let mut wrapped = Vec::with_capacity(args.len() + 2);
        wrapped.push("-n".to_owned());
        wrapped.push(program);
        wrapped.extend(args);
        Ok(("sudo".to_owned(), wrapped))
    }
}

#[cfg(windows)]
fn helper_works(helper: &str) -> bool {
    // Windows ships its own `sudo.exe`, and it answers `--version` with a version string while
    // sudo is switched off in Developer Settings; only the help text says it is unavailable.
    // Probe both flags and reject a helper whose answer admits it cannot elevate, otherwise
    // every command is wrapped in a `sudo` that fails with access denied.
    ["--version", "--help"].into_iter().all(|flag| {
        let mut command = std::process::Command::new(helper);
        bh_process::quiet_std(&mut command);
        command.arg(flag).output().is_ok_and(|output| {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .to_lowercase();
            usable(output.status.success(), &text)
        })
    })
}

#[cfg(windows)]
fn usable(success: bool, text: &str) -> bool {
    success && !text.contains("disabled")
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_off_switch_leaves_the_command_alone() {
        let (program, args) = super::wrap(
            "pwsh".to_owned(),
            vec!["-NoProfile".to_owned(), "-Command".to_owned()],
        )
        .unwrap();
        assert_eq!(program, "pwsh");
        assert_eq!(args, ["-NoProfile", "-Command"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_sudo_that_says_it_is_disabled_is_not_used() {
        let banner = "sudo is disabled on this machine. to enable it, go to the ".to_owned()
            + "developer settings page in the settings app";
        assert!(!super::usable(true, &banner));
        assert!(!super::usable(false, "sudo 1.0.1"));
        assert!(super::usable(true, "sudo 1.0.1"));
    }
}
