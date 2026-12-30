use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex, PoisonError},
};

const LIMIT: usize = 5_000;

const INSTEAD: &[(&[&str], &str)] = &[
    (&["git diff"], "git_changes"),
    (
        &[
            "git status",
            "git log",
            "git show",
            "git branch --list",
            "git branch -a",
        ],
        "git_inspect",
    ),
    (&["git blame", "git shortlog"], "git_history"),
    (&["git add"], "git_add"),
    (&["git commit"], "git_commit"),
    (&["git push", "git pull", "git fetch"], "git_sync"),
    (&["gh pr"], "github_pr"),
    (&["gh run", "gh workflow"], "github_actions"),
    (&["gh issue"], "github_issue"),
    (
        &[
            "cargo test",
            "npm test",
            "npm run test",
            "pnpm test",
            "yarn test",
            "pytest",
            "python -m pytest",
            "go test",
            "dotnet test",
            "flutter test",
            "dart test",
        ],
        "test",
    ),
    (
        &[
            "cargo check",
            "cargo clippy",
            "cargo fmt --check",
            "npm run lint",
            "npm run build",
            "npx tsc",
            "tsc --noemit",
            "flutter analyze",
            "dart analyze",
            "go vet",
            "dotnet build",
        ],
        "project_check",
    ),
    (
        &[
            "curl",
            "invoke-webrequest",
            "invoke-restmethod",
            "iwr",
            "irm",
            "wget",
        ],
        "web_inspect",
    ),
    (
        &["get-filehash", "sha256sum", "md5sum", "certutil -hashfile"],
        "file_inspect",
    ),
    (
        &["expand-archive", "compress-archive", "unzip", "zip"],
        "file_change",
    ),
    (
        &[
            "get-nettcpconnection",
            "netstat",
            "get-ciminstance win32_operatingsystem",
            "systeminfo",
        ],
        "system_info",
    ),
    (&["get-process", "tasklist", "ps aux"], "process"),
    (&["get-date", "date"], "runtime_info"),
    (&["sqlite3", "psql"], "database"),
    (&["start-sleep", "sleep"], "sleep"),
    (&["copy-item", "move-item", "cp", "mv"], "file_change"),
    (
        &[
            "npm outdated",
            "npm audit",
            "npm ls",
            "cargo tree",
            "cargo audit",
            "pip list",
            "pip show",
        ],
        "package_info",
    ),
];

const UNIX_ONLY: &[(&str, &str)] = &[
    ("grep", "use the grep tool"),
    ("sed", "use edit_file, or read_file with offset and limit"),
    ("awk", "use data_table, or grep"),
    ("head", "use read_file with limit, or Select-Object -First"),
    (
        "tail",
        "use file_peek with action tail, or Select-Object -Last",
    ),
    ("touch", "use write_file"),
    ("wc", "use Measure-Object"),
    ("which", "use Get-Command"),
    ("find", "use glob"),
    ("xargs", "use ForEach-Object"),
    ("export", "use $env:NAME = 'value'"),
    ("chmod", "Windows has no file modes; leave it out"),
    ("sudo", "Windows has no sudo here; leave it out"),
    ("python3", "use python, or py -3"),
    ("open", "use Start-Process"),
];

const CAUSES: &[(&[&str], &str)] = &[
    (
        &[
            "eaddrinuse",
            "address already in use",
            "only one usage of each socket address",
        ],
        "another program already uses that port; system_info with action ports shows which one",
    ),
    (
        &[
            "could not read package.json",
            "enoent: no such file or directory, open 'package.json'",
            "no package.json",
        ],
        "package.json is not in this folder; set folder to the one that has it",
    ),
    (
        &["could not find `cargo.toml`", "could not find cargo.toml"],
        "Cargo.toml is not in this folder; set folder to the one that has it",
    ),
    (
        &[
            "cannot find module",
            "module not found",
            "modulenotfounderror",
            "no module named",
        ],
        "a package is missing; install it with deps_update or the project's own install command, then run this again",
    ),
    (
        &["running scripts is disabled on this system"],
        "PowerShell scripts are blocked; call the .cmd version, for example npm.cmd, or run it with cmd /c",
    ),
    (
        &["not a git repository"],
        "this folder is not in a Git repository; set folder to the one that is",
    ),
    (
        &["blocking waiting for file lock"],
        "another build holds the lock; wait for it or use another target folder",
    ),
];

static TOLD: LazyLock<Mutex<HashSet<(String, &'static str)>>> = LazyLock::new(Mutex::default);

pub fn advised_tools() -> impl Iterator<Item = &'static str> {
    INSTEAD.iter().map(|(_, tool)| *tool)
}

fn segments(command: &str) -> impl Iterator<Item = String> {
    command
        .split(['\n', ';', '|'])
        .flat_map(|part| part.split("&&"))
        .map(|part| {
            part.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase()
        })
        .filter(|part| {
            !part.is_empty()
                && !["cd ", "set-location ", "sl ", "pushd "]
                    .iter()
                    .any(|start| part.starts_with(start))
        })
}

fn begins(segment: &str, start: &str) -> bool {
    segment
        .strip_prefix(start)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

fn instead(command: &str) -> Option<&'static str> {
    let first = segments(command).next()?;
    INSTEAD
        .iter()
        .find(|(starts, _)| starts.iter().any(|start| begins(&first, start)))
        .map(|(_, tool)| *tool)
}

pub(crate) fn note(scope: &str, command: &str) -> Option<String> {
    let tool = instead(command)?;
    let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
    if told.len() > LIMIT {
        told.clear();
    }
    told.insert((scope.to_owned(), tool)).then(|| {
        format!("[Barry has a tool for this: {tool}. It gives shorter, checked output, so prefer it next time.]")
    })
}

pub(crate) fn after_failure(command: &str, output: &str) -> Option<String> {
    let lowered = output.to_lowercase();
    let unknown = ["is not recognized as", "command not found"]
        .iter()
        .any(|text| lowered.contains(text));
    if unknown
        && let Some((name, advice)) = segments(command).find_map(|segment| {
            let word = segment.split(' ').next().unwrap_or_default().to_owned();
            UNIX_ONLY.iter().find(|(name, _)| *name == word)
        })
    {
        return Some(format!("[{name} does not exist in this shell: {advice}.]"));
    }
    CAUSES
        .iter()
        .find(|(signs, _)| signs.iter().any(|sign| lowered.contains(sign)))
        .map(|(_, advice)| format!("[Likely cause: {advice}.]"))
        .or_else(|| {
            unknown.then(|| {
                "[The program is not installed or not on PATH; system_info with action programs shows what is.]".to_owned()
            })
        })
}

#[cfg(test)]
mod tests {
    use super::{INSTEAD, after_failure, instead, note};

    #[test]
    fn a_command_with_a_tool_of_its_own_is_pointed_out_once() {
        assert_eq!(instead("cd app; git  status --short"), Some("git_inspect"));
        assert_eq!(instead("cd app && cargo test -p x"), Some("test"));
        assert_eq!(instead("cargo testify"), None);
        assert_eq!(instead("node build.js | git status"), None);
        assert!(
            note("advice-a", "git status")
                .unwrap()
                .contains("git_inspect")
        );
        assert_eq!(note("advice-a", "git log"), None);
        assert!(note("advice-b", "git log").is_some());
    }

    #[test]
    fn a_failure_with_a_known_cause_says_what_to_do() {
        let missing = "'sed' is not recognized as the name of a cmdlet";
        assert!(
            after_failure("ls | sed s/a/b/", missing)
                .unwrap()
                .contains("edit_file")
        );
        assert!(
            after_failure("foo", "foo: command not found")
                .unwrap()
                .contains("PATH")
        );
        assert!(
            after_failure("npm start", "Error: listen EADDRINUSE :::3000")
                .unwrap()
                .contains("ports")
        );
        assert_eq!(after_failure("cargo test", "assertion failed"), None);
    }

    #[test]
    fn every_named_tool_is_unique_enough_to_find() {
        for (starts, tool) in INSTEAD {
            assert!(!starts.is_empty() && !tool.is_empty());
            assert!(
                starts
                    .iter()
                    .all(|start| *start == start.to_ascii_lowercase())
            );
        }
    }
}
