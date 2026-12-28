use std::path::Path;

const MAX_ENTRIES: usize = 2000;
const MAX_VISITED: usize = 20_000;
const MAX_SUGGESTIONS: usize = 3;
const MAX_COMPARED: usize = 64;

pub(crate) fn distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (index, a) in left.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = index + 1;
        for (column, b) in right.iter().enumerate() {
            let above = row[column + 1];
            row[column + 1] = (diagonal + usize::from(a != *b))
                .min(above + 1)
                .min(row[column] + 1);
            diagonal = above;
        }
    }
    row[right.len()]
}

fn score(wanted: &str, candidate: &str) -> Option<usize> {
    if wanted == candidate {
        return Some(0);
    }
    let shorter = wanted.chars().count().min(candidate.chars().count());
    let longer = wanted.chars().count().max(candidate.chars().count());
    if shorter == 0 || longer > MAX_COMPARED {
        return None;
    }
    let changes = distance(wanted, candidate);
    if changes <= (longer / 3).max(1) {
        return Some(changes);
    }
    (shorter >= 4 && (wanted.contains(candidate) || candidate.contains(wanted)))
        .then_some(longer - shorter + MAX_COMPARED)
}

#[must_use]
pub fn closest<'a>(wanted: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let wanted = wanted.to_lowercase();
    let mut found: Vec<(usize, &str)> = candidates
        .into_iter()
        .filter_map(|candidate| {
            score(&wanted, &candidate.to_lowercase()).map(|score| (score, candidate))
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(_, candidate)| candidate)
        .collect()
}

fn siblings(folder: &Path, wanted: &str) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .take(MAX_ENTRIES)
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    closest(wanted, names.iter().map(String::as_str))
        .into_iter()
        .map(|name| folder.join(name))
        .collect()
}

fn same_name(root: &Path, wanted: &str) -> Vec<std::path::PathBuf> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            entry.depth() == 0
                || !entry.file_type().is_dir()
                || !(name.starts_with('.')
                    || matches!(name.as_ref(), "node_modules" | "target" | "dist" | "build"))
        })
        .take(MAX_VISITED)
        .flatten()
        .filter(|entry| {
            entry.file_type().is_file()
                && entry
                    .file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(wanted)
        })
        .take(MAX_SUGGESTIONS)
        .map(walkdir::DirEntry::into_path)
        .collect()
}

pub(crate) fn missing_file(root: Option<&Path>, path: &Path) -> String {
    let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
        return String::new();
    };
    let folder = path.parent().filter(|folder| folder.is_dir());
    let mut found = root.map_or_else(Vec::new, |root| same_name(root, &name));
    if let Some(folder) = folder {
        found.extend(siblings(folder, &name));
    }
    let ignore = root.map(crate::ignore_file::Ignore::load);
    let mut shown: Vec<String> = Vec::new();
    for path in found {
        if ignore
            .as_ref()
            .is_some_and(|ignore| ignore.is_ignored(&path, path.is_dir()))
        {
            continue;
        }
        let text = root.map_or_else(
            || path.display().to_string(),
            |root| crate::relative(root, &path),
        );
        if !shown.contains(&text) && shown.len() < MAX_SUGGESTIONS {
            shown.push(text);
        }
    }
    if !shown.is_empty() {
        return format!(". Did you mean {}?", shown.join(", "));
    }
    if folder.is_none()
        && let Some(existing) = path.ancestors().skip(1).find(|folder| folder.is_dir())
    {
        let text = root.map_or_else(
            || existing.display().to_string(),
            |root| crate::relative(root, existing),
        );
        let text = if text.is_empty() { "." } else { &text };
        return format!(". Its folder does not exist; the nearest existing folder is {text}");
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::{closest, distance, missing_file};

    #[test]
    fn close_names_are_ranked_and_unrelated_ones_are_left_out() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(
            closest(
                "read_fil",
                ["write_file", "read_file", "glob", "git_status"]
            ),
            ["read_file"]
        );
        assert_eq!(closest("zzz", ["read_file", "glob"]), [] as [&str; 0]);
    }

    #[test]
    fn a_missing_file_points_to_the_likely_one() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("settings.rs"), "x").unwrap();
        let moved = missing_file(Some(root.path()), &root.path().join("settings.rs"));
        assert!(moved.contains("src/settings.rs"), "{moved}");
        let typo = missing_file(Some(root.path()), &src.join("setings.rs"));
        assert!(typo.contains("src/settings.rs"), "{typo}");
        let folder = missing_file(Some(root.path()), &src.join("deep/none.txt"));
        assert!(
            folder.contains("nearest existing folder is src"),
            "{folder}"
        );
    }

    #[test]
    fn ignored_files_are_never_suggested() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".barryignore"), "secret.txt\n").unwrap();
        std::fs::write(root.path().join("secret.txt"), "x").unwrap();
        let text = missing_file(Some(root.path()), &root.path().join("secrets.txt"));
        assert!(!text.contains("secret.txt"), "{text}");
    }
}
