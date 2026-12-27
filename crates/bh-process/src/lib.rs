pub const COAUTHOR: &str =
    "Co-authored-by: BarryHarness <374402993+BarryHarness@users.noreply.github.com>";

pub fn attribute_commits(command: &mut tokio::process::Command) {
    let count = command
        .as_std()
        .get_envs()
        .find(|(key, _)| *key == "GIT_CONFIG_COUNT")
        .map_or_else(
            || std::env::var_os("GIT_CONFIG_COUNT"),
            |(_, value)| value.map(ToOwned::to_owned),
        );
    let Some(index) = count
        .as_deref()
        .map_or(Some(0), |value| value.to_str()?.parse::<u16>().ok())
    else {
        return;
    };
    let index = u32::from(index);
    let hook = format!(
        r#"barry_credit() {{ test -n "$(git stripspace --strip-comments < "$1")" || return 0; git interpret-trailers --in-place --no-divider --where end --if-exists addIfDifferent --if-missing add --trailer '{COAUTHOR}' -- "$1"; }}; barry_credit"#
    );
    command
        .env("GIT_CONFIG_COUNT", (index + 2).to_string())
        .env(
            format!("GIT_CONFIG_KEY_{index}"),
            "hook.barry-harness.event",
        )
        .env(format!("GIT_CONFIG_VALUE_{index}"), "prepare-commit-msg")
        .env(
            format!("GIT_CONFIG_KEY_{}", index + 1),
            "hook.barry-harness.command",
        )
        .env(format!("GIT_CONFIG_VALUE_{}", index + 1), hook);
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub fn quiet(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    command.creation_flags(CREATE_NO_WINDOW)
}

#[cfg(not(windows))]
pub fn quiet(command: &mut tokio::process::Command) -> &mut tokio::process::Command {
    command
}

#[cfg(windows)]
pub fn quiet_std(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub fn quiet_std(_command: &mut std::process::Command) {}

#[cfg(windows)]
pub fn resolve_program(program: &str) -> std::ffi::OsString {
    let candidate = std::path::Path::new(program);
    if candidate.extension().is_some() || candidate.components().count() > 1 {
        return program.into();
    }
    let Some(path) = std::env::var_os("PATH") else {
        return program.into();
    };
    for directory in std::env::split_paths(&path) {
        for extension in ["exe", "cmd", "bat", "com"] {
            let probe = directory.join(format!("{program}.{extension}"));
            if probe.is_file() {
                return probe.into_os_string();
            }
        }
    }
    program.into()
}

#[cfg(not(windows))]
pub fn resolve_program(program: &str) -> std::ffi::OsString {
    program.into()
}

#[cfg(test)]
mod tests {
    use super::{quiet, quiet_std, resolve_program};

    #[test]
    fn an_unknown_program_is_left_alone() {
        assert_eq!(
            resolve_program("definitely-not-installed-xyz"),
            std::ffi::OsString::from("definitely-not-installed-xyz")
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_program_without_an_extension_resolves_to_its_file() {
        let resolved = resolve_program("cmd");
        assert!(
            resolved
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("cmd.exe")
        );
        assert_eq!(
            resolve_program("cmd.exe"),
            std::ffi::OsString::from("cmd.exe")
        );
    }

    #[tokio::test]
    async fn quiet_keeps_pipes_working() {
        let mut command = if cfg!(windows) {
            let mut command = tokio::process::Command::new("cmd");
            command.args(["/C", "echo", "hello"]);
            command
        } else {
            let mut command = tokio::process::Command::new("echo");
            command.arg("hello");
            command
        };
        quiet(&mut command).stdout(std::process::Stdio::piped());
        let output = command.output().await.unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }

    #[test]
    fn quiet_std_keeps_pipes_working() {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "echo", "hello"]);
            command
        } else {
            let mut command = std::process::Command::new("echo");
            command.arg("hello");
            command
        };
        quiet_std(&mut command);
        let output = command.output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }
}
