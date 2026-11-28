use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{Outcome, lint, secrets};

pub(crate) enum GateKind {
    Cargo(&'static [&'static str]),
    LintComments,
    LintSecrets,
}

pub(crate) struct Gate {
    pub(crate) name: &'static str,
    pub(crate) kind: GateKind,
}

const GATES: [Gate; 5] = [
    Gate {
        name: "cargo fmt --check",
        kind: GateKind::Cargo(&["fmt", "--check"]),
    },
    Gate {
        name: "cargo clippy --locked --workspace --all-targets -- -D warnings",
        kind: GateKind::Cargo(&[
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ]),
    },
    Gate {
        name: "lint-comments",
        kind: GateKind::LintComments,
    },
    Gate {
        name: "cargo machete",
        kind: GateKind::Cargo(&["machete"]),
    },
    Gate {
        name: "cargo deny --locked check",
        kind: GateKind::Cargo(&["deny", "--locked", "check"]),
    },
];

const CARGO_RUN_VARIABLES: [&str; 5] = [
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "CARGO_CRATE_NAME",
    "CARGO_BIN_NAME",
    "CARGO_PRIMARY_PACKAGE",
];

pub fn run(root: &Path) -> io::Result<Outcome> {
    run_gates(root, &GATES)
}

pub(crate) fn run_gates(root: &Path, gates: &[Gate]) -> io::Result<Outcome> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    for gate in gates {
        println!("==> {}", gate.name);
        let outcome = match gate.kind {
            GateKind::Cargo(arguments) => run_cargo(&cargo, root, arguments)?,
            GateKind::LintComments => lint::run(root),
            GateKind::LintSecrets => secrets::run(root),
        };
        if let Outcome::Failed = outcome {
            eprintln!("gate failed: {}", gate.name);
            return Ok(Outcome::Failed);
        }
    }
    println!("all gates passed");
    Ok(Outcome::Passed)
}

fn run_cargo(cargo: &OsStr, root: &Path, arguments: &[&str]) -> io::Result<Outcome> {
    let mut command = Command::new(cargo);
    command.args(arguments).current_dir(root);
    if let Some(rc) = resource_compiler() {
        command.env("RC_x86_64_pc_windows_msvc", rc);
    }
    for (key, _) in env::vars_os() {
        if is_cargo_run_variable(&key) {
            command.env_remove(key);
        }
    }
    let status = command.status().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "failed to start {} {}: {error}",
                cargo.display(),
                arguments.join(" ")
            ),
        )
    })?;
    Ok(if status.success() {
        Outcome::Passed
    } else {
        Outcome::Failed
    })
}

fn resource_compiler() -> Option<PathBuf> {
    if env::var_os("RC_x86_64_pc_windows_msvc").is_some() {
        return None;
    }
    let kits = PathBuf::from(env::var_os("ProgramFiles(x86)")?)
        .join("Windows Kits")
        .join("10")
        .join("bin");
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(kits)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("x64").join("rc.exe"))
        .filter(|path| path.is_file())
        .collect();
    candidates.sort();
    candidates.pop()
}

fn is_cargo_run_variable(key: &OsStr) -> bool {
    key.to_str()
        .is_some_and(|key| key.starts_with("CARGO_PKG_") || CARGO_RUN_VARIABLES.contains(&key))
}
