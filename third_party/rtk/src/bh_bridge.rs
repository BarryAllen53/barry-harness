use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::cmds::cloud::container;
use crate::cmds::git::git_cmd;
use crate::cmds::go::go_cmd;
use crate::cmds::js::{deno_cmd, lint_cmd, next_cmd, ng_cmd, npm_cmd, pnpm_cmd};
use crate::cmds::rust::cargo_cmd;
use crate::cmds::system::pipe_cmd;

static RECOVERY: AtomicBool = AtomicBool::new(false);
static FAILURES: AtomicUsize = AtomicUsize::new(0);

pub fn failures() -> usize {
    FAILURES.load(Ordering::Relaxed)
}

pub(crate) fn recovery_enabled() -> bool {
    RECOVERY.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Git,
    Build,
    Test,
    Diagnostics,
    PackageManager,
    Search,
    Directory,
    Infrastructure,
    Logs,
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub id: &'static str,
    pub category: Category,
    pub run: fn(&str) -> String,
}

fn pipe(name: &str, input: &str) -> String {
    match pipe_cmd::resolve_filter(name) {
        Some(filter) => pipe_cmd::apply_filter(filter, input),
        None => input.to_string(),
    }
}

macro_rules! piped {
    ($fn_name:ident, $id:literal) => {
        fn $fn_name(input: &str) -> String {
            pipe($id, input)
        }
    };
}

piped!(cargo_test, "cargo-test");

fn cargo_build(input: &str) -> String {
    cargo_cmd::filter_cargo_build_labeled(input, "build", 0)
}
piped!(pytest, "pytest");
piped!(go_test, "go-test");
piped!(go_build, "go-build");
piped!(ctest, "ctest");
piped!(tsc, "tsc");
piped!(vitest, "vitest");
piped!(grep, "grep");
piped!(find, "find");
piped!(git_log, "git-log");
piped!(git_diff, "git-diff");
piped!(log, "log");
piped!(mypy, "mypy");
piped!(ruff_check, "ruff-check");
piped!(ruff_format, "ruff-format");
piped!(sqlfluff_lint, "sqlfluff-lint");
piped!(prettier, "prettier");
piped!(phpunit, "phpunit");
piped!(pest, "pest");
piped!(ecs, "ecs");
piped!(phpstan, "phpstan");
piped!(pint, "pint");

use Category::{
    Build, Diagnostics, Directory, Git, Infrastructure, Logs, PackageManager, Search, Test,
};

pub static FILTERS: [Entry; 40] = [
    Entry {
        id: "git-status",
        category: Git,
        run: git_cmd::filter_status_with_args,
    },
    Entry {
        id: "git-diff",
        category: Git,
        run: git_diff,
    },
    Entry {
        id: "git-log",
        category: Git,
        run: git_log,
    },
    Entry {
        id: "git-branch",
        category: Git,
        run: git_cmd::filter_branch_output,
    },
    Entry {
        id: "git-stash",
        category: Git,
        run: git_cmd::filter_stash_list,
    },
    Entry {
        id: "git-worktree",
        category: Git,
        run: git_cmd::filter_worktree_list,
    },
    Entry {
        id: "cargo-test",
        category: Test,
        run: cargo_test,
    },
    Entry {
        id: "cargo-build",
        category: Build,
        run: cargo_build,
    },
    Entry {
        id: "cargo-clippy",
        category: Diagnostics,
        run: cargo_cmd::filter_cargo_clippy,
    },
    Entry {
        id: "cargo-install",
        category: PackageManager,
        run: cargo_cmd::filter_cargo_install,
    },
    Entry {
        id: "pytest",
        category: Test,
        run: pytest,
    },
    Entry {
        id: "go-test",
        category: Test,
        run: go_test,
    },
    Entry {
        id: "go-build",
        category: Build,
        run: go_build,
    },
    Entry {
        id: "go-vet",
        category: Diagnostics,
        run: go_cmd::filter_go_vet,
    },
    Entry {
        id: "ctest",
        category: Test,
        run: ctest,
    },
    Entry {
        id: "phpunit",
        category: Test,
        run: phpunit,
    },
    Entry {
        id: "pest",
        category: Test,
        run: pest,
    },
    Entry {
        id: "vitest",
        category: Test,
        run: vitest,
    },
    Entry {
        id: "tsc",
        category: Diagnostics,
        run: tsc,
    },
    Entry {
        id: "mypy",
        category: Diagnostics,
        run: mypy,
    },
    Entry {
        id: "ruff-check",
        category: Diagnostics,
        run: ruff_check,
    },
    Entry {
        id: "ruff-format",
        category: Diagnostics,
        run: ruff_format,
    },
    Entry {
        id: "sqlfluff-lint",
        category: Diagnostics,
        run: sqlfluff_lint,
    },
    Entry {
        id: "prettier",
        category: Diagnostics,
        run: prettier,
    },
    Entry {
        id: "lint",
        category: Diagnostics,
        run: lint_cmd::filter_generic_lint,
    },
    Entry {
        id: "ecs",
        category: Diagnostics,
        run: ecs,
    },
    Entry {
        id: "phpstan",
        category: Diagnostics,
        run: phpstan,
    },
    Entry {
        id: "pint",
        category: Diagnostics,
        run: pint,
    },
    Entry {
        id: "deno",
        category: Diagnostics,
        run: deno_cmd::filter_deno_output,
    },
    Entry {
        id: "npm",
        category: PackageManager,
        run: npm_cmd::filter_npm_output,
    },
    Entry {
        id: "pnpm-install",
        category: PackageManager,
        run: pnpm_cmd::filter_pnpm_install,
    },
    Entry {
        id: "pnpm-failure",
        category: PackageManager,
        run: pnpm_cmd::filter_pnpm_failure,
    },
    Entry {
        id: "next-build",
        category: Build,
        run: next_cmd::filter_next_build,
    },
    Entry {
        id: "ng-build",
        category: Build,
        run: ng_cmd::filter_build,
    },
    Entry {
        id: "compose-ps",
        category: Infrastructure,
        run: container::format_compose_ps,
    },
    Entry {
        id: "compose-logs",
        category: Infrastructure,
        run: container::format_compose_logs,
    },
    Entry {
        id: "compose-build",
        category: Infrastructure,
        run: container::format_compose_build,
    },
    Entry {
        id: "grep",
        category: Search,
        run: grep,
    },
    Entry {
        id: "find",
        category: Directory,
        run: find,
    },
    Entry {
        id: "log",
        category: Logs,
        run: log,
    },
];

pub fn ids() -> impl Iterator<Item = &'static str> {
    FILTERS.iter().map(|entry| entry.id)
}

pub fn category(id: &str) -> Option<Category> {
    FILTERS
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| entry.category)
}

pub fn apply(id: &str, text: &str) -> Option<String> {
    let entry = FILTERS.iter().find(|entry| entry.id == id)?;
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (entry.run)(text))) {
        Ok(filtered) => Some(filtered),
        Err(_) => {
            FAILURES.fetch_add(1, Ordering::Relaxed);
            None
        }
    }
}

pub fn never_worse<'a>(original: &'a str, filtered: &'a str) -> &'a str {
    crate::core::guard::never_worse(original, filtered)
}

pub fn auto_detect_id(input: &str) -> Option<&'static str> {
    pipe_cmd::auto_detect_id(input)
}
