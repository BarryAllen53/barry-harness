use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use ignore::{DirEntry, Walk, WalkBuilder, gitignore::Gitignore};

use crate::ignore_file::Ignore;

const DEPENDENCIES: [&str; 11] = [
    "node_modules",
    ".venv",
    ".next",
    ".nuxt",
    "__pycache__",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".idea",
    ".vs",
    ".dart_tool",
];
const OUTPUTS: [&str; 5] = ["target", "dist", "build", "coverage", "venv"];
const MAX_SKIPPED: usize = 50;
const SHOWN_SKIPPED: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hidden {
    Skip,
    Search,
    SearchWithoutSecrets,
}

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub hidden: Hidden,
    pub respect_ignore: bool,
    pub max_depth: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            hidden: Hidden::Search,
            respect_ignore: true,
            max_depth: None,
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Skipped(Arc<Mutex<BTreeSet<String>>>);

impl Skipped {
    fn add(&self, root: &Path, path: &Path) {
        let mut names = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if names.len() < MAX_SKIPPED {
            names.insert(crate::relative(root, path));
        }
    }

    pub(crate) fn describe(&self) -> Option<String> {
        let names = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if names.is_empty() {
            return None;
        }
        let mut shown = names
            .iter()
            .take(SHOWN_SKIPPED)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        if names.len() > SHOWN_SKIPPED {
            shown.push_str(" and more");
        }
        Some(shown)
    }
}

fn in_repository(root: &Path) -> bool {
    root.ancestors()
        .find(|folder| folder.join(".git").exists())
        .is_some_and(|repository| {
            repository == root
                || !Gitignore::new(repository.join(".gitignore"))
                    .0
                    .matched_path_or_any_parents(root, true)
                    .is_ignore()
        })
}

fn is_generated(path: &Path, name: &str, in_repository: bool) -> bool {
    DEPENDENCIES.contains(&name)
        || (!in_repository && OUTPUTS.contains(&name))
        || path.join("CACHEDIR.TAG").is_file()
}

fn is_checkout_folder(path: &Path, name: &str) -> bool {
    name == "worktrees"
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|parent| parent == ".barry" || parent == ".claude")
}

pub(crate) fn is_dir(entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|kind| kind.is_dir())
}

pub(crate) fn is_file(entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|kind| kind.is_file())
}

pub(crate) fn walk(root: &Path, base: &Path, options: Options) -> (Walk, Skipped) {
    let skipped = Skipped::default();
    let seen = skipped.clone();
    let excluded = Ignore::load(root);
    let in_repository = in_repository(root);
    let root_rules = (options.respect_ignore && !in_repository && root != base)
        .then(|| Gitignore::new(root.join(".gitignore")).0);
    let root = root.to_path_buf();
    let mut builder = WalkBuilder::new(base);
    builder
        .standard_filters(false)
        .ignore(options.respect_ignore)
        .git_ignore(options.respect_ignore)
        .git_global(options.respect_ignore && in_repository)
        .git_exclude(options.respect_ignore && in_repository)
        .parents(options.respect_ignore && in_repository)
        .require_git(false)
        .max_depth(options.max_depth)
        .sort_by_file_name(Ord::cmp)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let path = entry.path();
            let directory = is_dir(entry);
            let name = entry.file_name().to_string_lossy();
            if name == ".git" || excluded.is_ignored(path, directory) {
                return false;
            }
            if root_rules
                .as_ref()
                .is_some_and(|rules| rules.matched(path, directory).is_ignore())
            {
                return false;
            }
            let unwanted = match options.hidden {
                Hidden::Skip => name.starts_with('.'),
                Hidden::Search => false,
                Hidden::SearchWithoutSecrets => name.starts_with(".env"),
            };
            let generated = directory
                && (is_checkout_folder(path, &name)
                    || (options.respect_ignore && is_generated(path, &name, in_repository)));
            if unwanted || generated {
                seen.add(&root, path);
                return false;
            }
            true
        });
    (builder.build(), skipped)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Hidden, Options, is_file, walk};

    fn write(root: &Path, name: &str) {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "text").unwrap();
    }

    fn found(root: &Path, base: &Path, options: Options) -> Vec<String> {
        walk(root, base, options)
            .0
            .filter_map(Result::ok)
            .filter(is_file)
            .map(|entry| crate::relative(root, entry.path()))
            .filter(|name| !name.ends_with(".gitignore"))
            .collect()
    }

    fn visible() -> Options {
        Options {
            hidden: Hidden::Skip,
            ..Options::default()
        }
    }

    #[test]
    fn gitignore_rules_apply_with_and_without_a_repository() {
        for repository in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path();
            if repository {
                std::fs::create_dir(root.join(".git")).unwrap();
            }
            std::fs::write(root.join(".gitignore"), "generated/\n*.log\n!keep.log\n").unwrap();
            for name in [
                "src/a.txt",
                "src/b.log",
                "src/keep.log",
                "src/generated/c.txt",
                "generated/d.txt",
            ] {
                write(root, name);
            }
            assert_eq!(found(root, root, visible()), ["src/a.txt", "src/keep.log"]);
            assert_eq!(
                found(root, &root.join("src"), visible()),
                ["src/a.txt", "src/keep.log"]
            );
            assert_eq!(
                found(root, &root.join("generated"), visible()),
                ["generated/d.txt"]
            );
            let everything = Options {
                respect_ignore: false,
                ..visible()
            };
            assert_eq!(found(root, root, everything).len(), 5);
        }
    }

    #[test]
    fn output_folders_that_git_keeps_are_searched() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for name in ["build/tool.txt", "node_modules/x.txt", "cache/y.txt"] {
            write(root, name);
        }
        write(root, "cache/CACHEDIR.TAG");
        assert_eq!(found(root, root, visible()), [""; 0]);
        let (files, skipped) = walk(root, root, visible());
        assert_eq!(files.count(), 1);
        assert_eq!(
            skipped.describe().as_deref(),
            Some("build, cache, node_modules")
        );
        std::fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(found(root, root, visible()), ["build/tool.txt"]);
    }

    #[test]
    fn a_project_that_an_outer_repository_ignores_is_still_searched() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path();
        std::fs::create_dir(home.join(".git")).unwrap();
        std::fs::write(home.join(".gitignore"), "*\n").unwrap();
        write(home, "project/src/a.txt");
        let project = home.join("project");
        assert_eq!(found(&project, &project, visible()), ["src/a.txt"]);
    }

    #[test]
    fn hidden_files_other_checkouts_and_excluded_files_follow_their_own_rules() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        std::fs::write(root.join(".barryignore"), "private/\n").unwrap();
        for name in [
            ".github/w.txt",
            ".env.local",
            ".barry/worktrees/one/a.txt",
            "private/p.txt",
        ] {
            write(root, name);
        }
        assert_eq!(found(root, root, visible()), [""; 0]);
        let all = found(root, root, Options::default());
        assert_eq!(all, [".barryignore", ".env.local", ".github/w.txt"]);
        let quiet = Options {
            hidden: Hidden::SearchWithoutSecrets,
            ..Options::default()
        };
        let (files, skipped) = walk(root, root, quiet);
        assert_eq!(files.filter_map(Result::ok).filter(is_file).count(), 2);
        let skipped = skipped.describe().unwrap();
        assert_eq!(skipped, ".barry/worktrees, .env.local");
    }
}
