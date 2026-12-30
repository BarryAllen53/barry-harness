#![cfg(windows)]

use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use sha2 as _;
use windows as _;

const DETACHED_PROCESS: u32 = 8;

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bh-contain-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&path).ok();
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn run(project: &Path, script: &str) -> Output {
    let plan = bh_sandbox::Plan {
        projects: vec![project.to_path_buf()],
        program: "powershell".into(),
        args: ["-NoProfile", "-NonInteractive", "-Command", script]
            .map(Into::into)
            .to_vec(),
        ..bh_sandbox::Plan::default()
    };
    Command::new(env!("CARGO_BIN_EXE_bh-sandbox"))
        .args(plan.into_args())
        .current_dir(project)
        .creation_flags(DETACHED_PROCESS)
        .output()
        .unwrap()
}

#[test]
fn a_command_writes_in_the_project_and_nowhere_else() {
    let project = scratch("project");
    let outside = scratch("outside");
    std::fs::write(outside.join("keep.txt"), "original").unwrap();
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::write(project.join("sub/old.txt"), "old").unwrap();
    let there = outside.display();
    let script = format!(
        "Set-Content new.txt 'made'; Set-Content sub/old.txt 'changed'; \
         Get-Content '{there}\\keep.txt'; \
         Set-Content '{there}\\keep.txt' 'harmed' -ErrorAction SilentlyContinue; \
         Remove-Item '{there}\\keep.txt' -ErrorAction SilentlyContinue; \
         Set-Content '{there}\\planted.txt' 'x' -ErrorAction SilentlyContinue; exit 7"
    );
    let output = run(&project, &script);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("original"));
    let read = |path: PathBuf| std::fs::read_to_string(path).unwrap().trim().to_owned();
    assert_eq!(read(project.join("new.txt")), "made");
    assert_eq!(read(project.join("sub/old.txt")), "changed");
    assert_eq!(read(outside.join("keep.txt")), "original");
    assert!(!outside.join("planted.txt").exists());
    std::fs::remove_dir_all(project).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}

#[test]
fn a_child_of_a_command_is_confined_as_well() {
    let project = scratch("child");
    let outside = scratch("child-outside");
    let there = outside.display();
    let output = run(
        &project,
        &format!(
            "cmd /c \"echo child ran & echo x > ok.txt & echo x > {there}\\planted.txt\"; exit 0"
        ),
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("child ran"));
    assert!(project.join("ok.txt").exists());
    assert!(!outside.join("planted.txt").exists());
    std::fs::remove_dir_all(project).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}
