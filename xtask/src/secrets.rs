use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

use walkdir::{DirEntry, WalkDir};

use crate::Outcome;

const ROOT_ONLY_SKIPPED_DIRECTORIES: [&str; 4] = ["target", "dist", "graphify-out", "third_party"];
const SKIPPED_DIRECTORIES: [&str; 2] = [".git", "node_modules"];
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

struct Pattern {
    kind: &'static str,
    prefix: &'static str,
    minimum: usize,
    tail: fn(char) -> bool,
}

const fn alphanumeric_dash_underscore(value: char) -> bool {
    value.is_ascii_alphanumeric() || matches!(value, '-' | '_')
}

const fn alphanumeric(value: char) -> bool {
    value.is_ascii_alphanumeric()
}

const fn digits_and_dashes(value: char) -> bool {
    value.is_ascii_digit() || value.is_ascii_alphanumeric() || value == '-'
}

const fn upper_alphanumeric(value: char) -> bool {
    value.is_ascii_uppercase() || value.is_ascii_digit()
}

const PATTERNS: [Pattern; 6] = [
    Pattern {
        kind: "an OpenAI style key",
        prefix: "sk-",
        minimum: 20,
        tail: alphanumeric_dash_underscore,
    },
    Pattern {
        kind: "a Google API key",
        prefix: "AIza",
        minimum: 30,
        tail: alphanumeric_dash_underscore,
    },
    Pattern {
        kind: "a GitHub token",
        prefix: "ghp_",
        minimum: 30,
        tail: alphanumeric,
    },
    Pattern {
        kind: "a GitHub token",
        prefix: "github_pat_",
        minimum: 20,
        tail: alphanumeric_dash_underscore,
    },
    Pattern {
        kind: "a Slack token",
        prefix: "xoxb-",
        minimum: 10,
        tail: digits_and_dashes,
    },
    Pattern {
        kind: "an AWS access key id",
        prefix: "AKIA",
        minimum: 16,
        tail: upper_alphanumeric,
    },
];

const PRIVATE_KEY_MARKER: &str = "-----BEGIN ";
const PRIVATE_KEY_SUFFIX: &str = "PRIVATE KEY-----";

#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    path: PathBuf,
    line: usize,
    kind: &'static str,
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}:{}: {}",
            self.path.display(),
            self.line,
            self.kind
        )
    }
}

pub fn run(root: &Path) -> Outcome {
    let findings = scan_tree(root);
    for finding in &findings {
        println!("{finding}");
    }
    if findings.is_empty() {
        println!("lint-secrets: no credentials found");
        Outcome::Passed
    } else {
        eprintln!("lint-secrets: {} finding(s)", findings.len());
        Outcome::Failed
    }
}

fn scan_tree(root: &Path) -> Vec<Finding> {
    let mut findings = Vec::new();
    let entries = WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| !is_skipped_directory(entry));
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(source) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let path = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_path_buf();
        for (line, kind) in scan_text(&source) {
            findings.push(Finding {
                path: path.clone(),
                line,
                kind,
            });
        }
    }
    findings
}

fn scan_text(source: &str) -> Vec<(usize, &'static str)> {
    let mut findings = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let number = index + 1;
        if line.contains(PRIVATE_KEY_MARKER) && line.contains(PRIVATE_KEY_SUFFIX) {
            findings.push((number, "a private key block"));
            continue;
        }
        for pattern in &PATTERNS {
            if matches(line, pattern) {
                findings.push((number, pattern.kind));
                break;
            }
        }
    }
    findings
}

fn matches(line: &str, pattern: &Pattern) -> bool {
    let mut rest = line;
    while let Some(index) = rest.find(pattern.prefix) {
        let tail = &rest[index + pattern.prefix.len()..];
        let length = tail
            .chars()
            .take_while(|value| (pattern.tail)(*value))
            .count();
        if length >= pattern.minimum {
            return true;
        }
        rest = &tail[length..];
    }
    false
}

fn is_skipped_directory(entry: &DirEntry) -> bool {
    if entry.depth() == 0 || !entry.file_type().is_dir() {
        return false;
    }
    let Some(name) = entry.file_name().to_str() else {
        return false;
    };
    SKIPPED_DIRECTORIES.contains(&name)
        || (entry.depth() == 1 && ROOT_ONLY_SKIPPED_DIRECTORIES.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::{Finding, scan_text};

    fn key(prefix: &str, length: usize) -> String {
        format!("{prefix}{}", "A".repeat(length))
    }

    fn kinds(source: &str) -> Vec<(usize, &'static str)> {
        scan_text(source)
    }

    #[test]
    fn a_pasted_key_is_reported_without_being_echoed() {
        let source = format!("let key = \"{}\";\n", key("sk-", 32));
        let findings = kinds(&source);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].0, 1);
        let finding = Finding {
            path: "src/lib.rs".into(),
            line: findings[0].0,
            kind: findings[0].1,
        };
        let shown = finding.to_string();
        assert!(!shown.contains(&key("sk-", 32)), "{shown}");
        assert!(shown.contains("src/lib.rs:1"), "{shown}");
    }

    #[test]
    fn the_supported_prefixes_are_caught() {
        for prefix in ["sk-", "AIza", "ghp_", "github_pat_", "xoxb-", "AKIA"] {
            let source = key(prefix, 40);
            assert_eq!(kinds(&source).len(), 1, "{prefix}");
        }
        let block = ["-----", "BEGIN ", "RSA ", "PRIVATE KEY-----"].concat();
        assert_eq!(kinds(&block).len(), 1, "a private key block");
    }

    #[test]
    fn short_mentions_and_ordinary_code_are_left_alone() {
        assert_eq!(kinds("sk-1"), Vec::new());
        assert_eq!(kinds("the sk- prefix names an OpenAI key"), Vec::new());
        assert_eq!(kinds("AIzaKey-1"), Vec::new());
        assert_eq!(kinds("-----BEGIN -----"), Vec::new());
    }
}
