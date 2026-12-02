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

#[cfg(test)]
mod tests {
    use super::{quiet, quiet_std};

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
