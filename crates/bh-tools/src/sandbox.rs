use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use bh_types::ErrorCode;

use crate::guard::ToolError;

const CACHES: [(&str, &str); 8] = [
    ("USERPROFILE", ".cargo/registry"),
    ("USERPROFILE", ".cargo/git"),
    ("USERPROFILE", ".cargo/.package-cache"),
    ("USERPROFILE", ".cargo/.package-cache-mutate"),
    ("USERPROFILE", ".cargo/.global-cache"),
    ("LOCALAPPDATA", "npm-cache"),
    ("LOCALAPPDATA", "pip/Cache"),
    ("LOCALAPPDATA", "uv/cache"),
];

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn roots() -> &'static Mutex<BTreeSet<PathBuf>> {
    static ROOTS: OnceLock<Mutex<BTreeSet<PathBuf>>> = OnceLock::new();
    ROOTS.get_or_init(Mutex::default)
}

pub fn allow_root(root: &Path) {
    if enabled() {
        roots()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(root.to_path_buf());
    }
}

fn project_of(cwd: &Path, known: &BTreeSet<PathBuf>) -> PathBuf {
    known
        .iter()
        .filter(|root| cwd.starts_with(root))
        .max_by_key(|root| root.components().count())
        .map_or_else(|| cwd.to_path_buf(), Clone::clone)
}

fn linked_repository(root: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(root.join(".git")).ok()?;
    let folder = root.join(link.strip_prefix("gitdir:")?.trim());
    let shared = std::fs::read_to_string(folder.join("commondir")).ok()?;
    folder.join(shared.trim()).canonicalize().ok()
}

pub(crate) struct Wrapped {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub scratch: PathBuf,
}

pub(crate) fn wrap(program: OsString, args: &[String], cwd: &Path) -> Result<Wrapped, ToolError> {
    let failed = |error: std::io::Error| {
        ToolError::new(
            ErrorCode::ToolFailed,
            format!("the command sandbox could not be prepared: {error}"),
        )
    };
    let helper = std::env::current_exe().map_err(failed)?;
    let scratch = std::env::temp_dir().join("BarryHarness").join("sandbox");
    std::fs::create_dir_all(&scratch).map_err(failed)?;
    let root = project_of(cwd, &roots().lock().unwrap_or_else(PoisonError::into_inner));
    let mut projects = vec![root];
    projects.extend(linked_repository(&projects[0]));
    let mut shared = vec![scratch.clone()];
    shared.extend(
        CACHES
            .iter()
            .filter_map(|(base, path)| Some(PathBuf::from(std::env::var_os(base)?).join(path)))
            .filter(|path| path.exists()),
    );
    let plan = bh_sandbox::Plan {
        projects,
        shared,
        program,
        args: args.iter().map(OsString::from).collect(),
    };
    Ok(Wrapped {
        program: helper,
        args: plan.into_args(),
        scratch,
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, path::Path};

    use super::{linked_repository, project_of, wrap};

    #[test]
    fn the_sandbox_is_off_until_it_is_turned_on() {
        assert!(!super::enabled());
    }

    #[test]
    fn a_command_may_write_in_the_closest_known_project() {
        let known: BTreeSet<_> = ["C:/work/app", "C:/work/app/.barry/worktrees/one"]
            .map(Into::into)
            .into();
        assert_eq!(
            project_of(Path::new("C:/work/app/src"), &known),
            Path::new("C:/work/app")
        );
        assert_eq!(
            project_of(Path::new("C:/work/app/.barry/worktrees/one/src"), &known),
            Path::new("C:/work/app/.barry/worktrees/one")
        );
        assert_eq!(
            project_of(Path::new("C:/other"), &known),
            Path::new("C:/other")
        );
    }

    #[test]
    fn the_helper_receives_the_command_after_its_folders() {
        let folder = std::env::temp_dir().join(format!("bh-wrap-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let wrapped = wrap("pwsh".into(), &["-Command".into(), "ls".into()], &folder).unwrap();
        let plan = bh_sandbox::Plan::from_args(wrapped.args.into_iter().skip(1)).unwrap();
        assert_eq!(plan.projects, std::slice::from_ref(&folder));
        assert_eq!(plan.shared[0], wrapped.scratch);
        assert_eq!(plan.args, ["-Command", "ls"]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_linked_checkout_may_write_to_its_repository() {
        let base = std::env::temp_dir().join(format!("bh-linked-{}", std::process::id()));
        let entry = base.join("repo/.git/worktrees/one");
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::create_dir_all(base.join("one")).unwrap();
        std::fs::write(entry.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            base.join("one/.git"),
            format!("gitdir: {}\n", entry.display()),
        )
        .unwrap();
        assert_eq!(
            linked_repository(&base.join("one")),
            base.join("repo/.git").canonicalize().ok()
        );
        assert_eq!(linked_repository(&base.join("repo")), None);
        std::fs::remove_dir_all(base).unwrap();
    }
}
