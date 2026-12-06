use std::path::{Path, PathBuf};

use bh_types::ErrorCode;
use globset::{Glob, GlobBuilder, GlobMatcher};

use crate::guard::ToolError;

pub const FILE_NAME: &str = ".barryignore";

pub fn refuse(root: &Path, path: &Path) -> Result<(), ToolError> {
    let ignore = Ignore::load(root);
    if ignore.is_ignored(path, path.is_dir()) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!(
                "{} is excluded by {FILE_NAME} and cannot be read",
                crate::relative(root, path)
            ),
        ));
    }
    Ok(())
}

struct Rule {
    matcher: GlobMatcher,
    negate: bool,
    directory_only: bool,
}

pub struct Ignore {
    roots: Vec<PathBuf>,
    rules: Vec<Rule>,
}

fn compile(line: &str) -> Option<Rule> {
    let line = line.trim_end();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (negate, body) = match line.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let (body, directory_only) = match body.strip_suffix('/') {
        Some(rest) => (rest, true),
        None => (body, false),
    };
    let anchored = body.starts_with('/') || body.trim_start_matches('/').contains('/');
    let body = body.trim_start_matches('/');
    if body.is_empty() {
        return None;
    }
    let pattern = if anchored {
        body.to_owned()
    } else {
        format!("**/{body}")
    };
    let glob: Glob = GlobBuilder::new(&pattern)
        .literal_separator(true)
        .build()
        .ok()?;
    Some(Rule {
        matcher: glob.compile_matcher(),
        negate,
        directory_only,
    })
}

impl Ignore {
    pub fn load(root: &Path) -> Self {
        let text = std::fs::read_to_string(root.join(FILE_NAME)).unwrap_or_default();
        Self::parse(root, &text)
    }

    pub fn parse(root: &Path, text: &str) -> Self {
        let mut roots = vec![root.to_path_buf()];
        if let Ok(canonical) = root.canonicalize() {
            let canonical = crate::guard::plain(&canonical);
            if !roots.contains(&canonical) {
                roots.push(canonical);
            }
        }
        Self {
            roots,
            rules: text.lines().filter_map(compile).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        let Some(relative) = self
            .roots
            .iter()
            .find_map(|root| path.strip_prefix(root).ok())
        else {
            return false;
        };
        let parts: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        if parts.is_empty() {
            return false;
        }
        let mut ignored = false;
        for rule in &self.rules {
            let mut hit = false;
            for end in 1..=parts.len() {
                let candidate = parts[..end].join("/");
                let candidate_is_dir = end < parts.len() || is_dir;
                if rule.directory_only && !candidate_is_dir {
                    continue;
                }
                if rule.matcher.is_match(&candidate) {
                    hit = true;
                    break;
                }
            }
            if hit {
                ignored = !rule.negate;
            }
        }
        ignored
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Ignore;

    fn check(text: &str, path: &str, is_dir: bool) -> bool {
        let root = Path::new("C:/project");
        Ignore::parse(root, text).is_ignored(&root.join(path), is_dir)
    }

    #[test]
    fn a_plain_name_matches_at_any_depth() {
        assert!(check("secrets.txt", "secrets.txt", false));
        assert!(check("secrets.txt", "deep/er/secrets.txt", false));
        assert!(!check("secrets.txt", "notes.txt", false));
    }

    #[test]
    fn a_directory_rule_covers_everything_below_it() {
        assert!(check("archive/", "archive/old/a.txt", false));
        assert!(check("archive/", "archive", true));
        assert!(!check("archive/", "archive", false));
    }

    #[test]
    fn a_leading_slash_anchors_to_the_project_root() {
        assert!(check("/packages/", "packages/a.rs", false));
        assert!(!check("/packages/", "src/packages/a.rs", false));
    }

    #[test]
    fn wildcards_and_negation_follow_the_last_matching_rule() {
        let rules = "*.md\n!README.md\n";
        assert!(check(rules, "docs/guide.md", false));
        assert!(!check(rules, "README.md", false));
    }

    #[test]
    fn a_root_spelled_another_way_still_matches_the_canonical_paths_the_tools_use() {
        let base = std::env::temp_dir().join(format!("bh-ignore-root-{}", std::process::id()));
        std::fs::create_dir_all(base.join("sub")).unwrap();
        let spelled = base.join("sub").join("..");
        let ignore = Ignore::parse(&spelled, "secret.txt");
        let canonical = crate::guard::plain(&base.canonicalize().unwrap());
        assert!(ignore.is_ignored(&canonical.join("secret.txt"), false));
        assert!(ignore.is_ignored(&spelled.join("secret.txt"), false));
        assert!(!ignore.is_ignored(&canonical.join("open.txt"), false));
        std::fs::remove_dir_all(base).ok();
    }

    #[test]
    fn comments_blank_lines_and_other_roots_are_ignored() {
        assert!(!check("# secrets.txt\n\n", "secrets.txt", false));
        let ignore = Ignore::parse(Path::new("C:/project"), "a.txt");
        assert!(!ignore.is_ignored(Path::new("D:/other/a.txt"), false));
    }
}
