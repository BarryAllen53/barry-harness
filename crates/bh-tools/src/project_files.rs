use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

use globset::GlobBuilder;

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

pub fn watch_stamp(root: &Path, pattern: &str) -> Result<u64, String> {
    let wanted = pattern.trim().replace('\\', "/");
    let wanted = wanted.trim_start_matches("./").trim_end_matches('/');
    let glob = GlobBuilder::new(wanted)
        .literal_separator(true)
        .build()
        .map_err(|_| "The watched path is not a valid pattern.".to_owned())?
        .compile_matcher();
    let inside = format!("{wanted}/");
    let mut hasher = DefaultHasher::new();
    let options = Options {
        hidden: Hidden::Search,
        ..Options::default()
    };
    let files = walk(root, root, options)
        .0
        .filter_map(Result::ok)
        .filter(is_file)
        .take(MAX_SCANNED);
    for entry in files {
        let path = crate::relative(root, entry.path()).replace('\\', "/");
        if !(wanted == "." || path.starts_with(&inside) || glob.is_match(&path)) {
            continue;
        }
        path.hash(&mut hasher);
        if let Ok(about) = entry.metadata() {
            about.len().hash(&mut hasher);
            about.modified().ok().hash(&mut hasher);
        }
    }
    Ok(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::{project_files, rank, watch_stamp};

    #[test]
    fn a_watch_notices_new_changed_and_removed_files_only_where_it_looks() {
        let root = std::env::temp_dir().join(format!("bh-watch-stamp-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/a.rs"), "one").unwrap();
        std::fs::write(root.join("notes.md"), "one").unwrap();
        let stamps = |root: &std::path::Path| {
            ["src", "src/**/*.rs", "notes.md", "."].map(|path| watch_stamp(root, path).unwrap())
        };
        let before = stamps(&root);
        assert_eq!(before, stamps(&root));
        std::fs::write(root.join("notes.md"), "longer").unwrap();
        let notes = stamps(&root);
        assert_eq!((notes[0], notes[1]), (before[0], before[1]));
        assert!(notes[2] != before[2] && notes[3] != before[3]);
        std::fs::write(root.join("src/deep/b.rs"), "two").unwrap();
        let added = stamps(&root);
        assert!(added[0] != notes[0] && added[1] != notes[1]);
        assert_eq!(added[2], notes[2]);
        std::fs::remove_file(root.join("src/deep/b.rs")).unwrap();
        assert_eq!(stamps(&root)[0], notes[0]);
        assert!(watch_stamp(&root, "[").is_err());
        std::fs::remove_dir_all(root).ok();
    }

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
