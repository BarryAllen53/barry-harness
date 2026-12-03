use std::sync::atomic::{AtomicBool, Ordering};

use bh_types::ErrorCode;

use crate::guard::ToolError;

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn wrap(program: String, args: Vec<String>) -> Result<(String, Vec<String>), ToolError> {
    if !enabled() {
        return Ok((program, args));
    }
    #[cfg(windows)]
    {
        let helper = if crate::which("gsudo") {
            "gsudo"
        } else if crate::which("sudo") {
            "sudo"
        } else {
            return Err(ToolError::new(
                ErrorCode::ToolFailed,
                "administrator mode needs gsudo or sudo.exe; install gsudo or enable Sudo in Windows Settings and try again",
            ));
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
}
