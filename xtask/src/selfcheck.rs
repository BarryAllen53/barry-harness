use std::{io, path::Path};

use crate::{
    Outcome,
    check::{Gate, GateKind, run_gates},
};

const SELFCHECK: [Gate; 5] = [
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
        name: "lint-secrets",
        kind: GateKind::LintSecrets,
    },
    Gate {
        name: "cargo test --locked --workspace",
        kind: GateKind::Cargo(&["test", "--locked", "--workspace"]),
    },
];

pub fn run(root: &Path) -> io::Result<Outcome> {
    run_gates(root, &SELFCHECK)
}
