use std::{ffi::OsString, path::PathBuf};

pub const COMMAND: &str = "sandbox-run";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub projects: Vec<PathBuf>,
    pub shared: Vec<PathBuf>,
    pub program: OsString,
    pub args: Vec<OsString>,
}

impl Plan {
    #[must_use]
    pub fn into_args(self) -> Vec<OsString> {
        let mut args = vec![OsString::from(COMMAND)];
        for (flag, folders) in [("--project", self.projects), ("--shared", self.shared)] {
            for folder in folders {
                args.push(flag.into());
                args.push(folder.into_os_string());
            }
        }
        args.push("--".into());
        args.push(self.program);
        args.extend(self.args);
        args
    }

    pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut args = args.into_iter();
        let mut plan = Self::default();
        while let Some(flag) = args.next() {
            if flag == "--" {
                plan.program = args.next().ok_or("no program was given")?;
                plan.args = args.collect();
                return Ok(plan);
            }
            let folder = PathBuf::from(args.next().ok_or("a folder is missing")?);
            match flag.to_str() {
                Some("--project") => plan.projects.push(folder),
                Some("--shared") => plan.shared.push(folder),
                _ => return Err(format!("unknown option {}", flag.to_string_lossy())),
            }
        }
        Err("no program was given".to_owned())
    }
}

#[cfg(windows)]
mod windows_run;
#[cfg(windows)]
pub use windows_run::run;

#[cfg(not(windows))]
pub fn run(_plan: &Plan) -> Result<u32, String> {
    Err("the command sandbox needs Windows".to_owned())
}

#[cfg(test)]
mod tests {
    use super::Plan;

    #[test]
    fn a_plan_survives_the_command_line() {
        let plan = Plan {
            projects: vec!["C:\\my work".into()],
            shared: vec!["C:\\cache".into(), "C:\\temp".into()],
            program: "pwsh".into(),
            args: vec!["-Command".into(), "echo -- \"hi\"".into()],
        };
        let args = plan.clone().into_args();
        assert_eq!(Plan::from_args(args.into_iter().skip(1)), Ok(plan));
        assert!(Plan::from_args(["--project".into()]).is_err());
        assert!(Plan::from_args(["--other".into(), "x".into()]).is_err());
    }
}
