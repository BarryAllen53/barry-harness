use std::path::Path;

use crate::walk::{Hidden, Options, is_file, walk};

const MAX_SCANNED: usize = 40_000;

fn rank(path: &str, needle: &str) -> Option<(u8, usize)> {
    if needle.is_empty() {
        return Some((0, path.matches('/').count()));
    }
    let lowered = path.to_lowercase();
    let name = lowered.rsplit('/').next().unwrap_or(&lowered);
    let tier = if name == needle {
        0
    } else if name.starts_with(needle) {
        1
    } else if name.contains(needle) {
        2
    } else if lowered.contains(needle) {
        3
    } else {
        let mut rest = needle.chars().peekable();
        for symbol in lowered.chars() {
            rest.next_if_eq(&symbol);
        }
        if rest.peek().is_some() {
            return None;
        }
        4
    };
    Some((tier, path.len()))
}

pub fn project_files(root: &Path, query: &str, limit: usize) -> Vec<String> {
    let needle = query.trim().replace('\\', "/").to_lowercase();
    let options = Options {
        hidden: Hidden::SearchWithoutSecrets,
        ..Options::default()
    };
    let mut found: Vec<((u8, usize), String)> = walk(root, root, options)
        .0
        .filter_map(Result::ok)
        .filter(is_file)
        .take(MAX_SCANNED)
        .filter_map(|entry| {
            let path = crate::relative(root, entry.path()).replace('\\', "/");
            rank(&path, &needle).map(|rank| (rank, path))
        })
        .collect();
    found.sort();
    found.truncate(limit);
    found.into_iter().map(|(_, path)| path).collect()
}

#[cfg(test)]
mod tests {
    use super::{project_files, rank};

    #[test]
    fn the_best_name_match_comes_first() {
        assert!(rank("src/app.rs", "app.rs") < rank("src/app.rs.bak", "app.rs"));
        assert!(rank("src/app.rs", "app") < rank("app/other.rs", "app"));
        assert!(rank("src/session_list.rs", "slist").is_some());
        assert_eq!(rank("src/app.rs", "zzz"), None);
    }

    #[test]
    fn ignored_and_secret_files_are_left_out() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for (name, text) in [
            (".gitignore", "secret.txt\n"),
            (".env", "KEY=1"),
            ("secret.txt", "x"),
            ("src/app.rs", "x"),
            ("node_modules/a/app.js", "x"),
        ] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        assert_eq!(project_files(root, "", 10), [".gitignore", "src/app.rs"]);
        assert_eq!(project_files(root, "SRC\\APP", 10), ["src/app.rs"]);
    }
}
