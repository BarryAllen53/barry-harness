use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use crate::content_digest;

pub(crate) const MIN_REPEAT_BYTES: usize = 300;
pub const REPEATED_RANGE_NOTE: &str = "were read earlier in this conversation and are not repeated";
const EARLIER_MARKER: &str = "earlier in this conversation";

pub fn refers_to_earlier_output(text: &str) -> bool {
    text.contains(EARLIER_MARKER)
}

#[derive(Default)]
struct Scope {
    files: HashMap<PathBuf, FileView>,
    outputs: HashMap<String, [u8; 32]>,
}

struct FileView {
    digest: [u8; 32],
    covered: Vec<(u64, u64)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    Known,
    Gap { first: u64, last: u64 },
}

fn scopes() -> &'static Mutex<HashMap<String, Scope>> {
    static SCOPES: OnceLock<Mutex<HashMap<String, Scope>>> = OnceLock::new();
    SCOPES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_scope<T>(scope: &str, action: impl FnOnce(&mut Scope) -> T) -> T {
    let mut scopes = scopes().lock().unwrap_or_else(PoisonError::into_inner);
    action(scopes.entry(scope.to_owned()).or_default())
}

pub(crate) fn lookup(scope: &str, path: &Path, digest: [u8; 32], start: u64, end: u64) -> Lookup {
    with_scope(scope, |scope| {
        let Some(view) = scope.files.get(path).filter(|view| view.digest == digest) else {
            return Lookup::Gap {
                first: start,
                last: end,
            };
        };
        match (
            first_uncovered(&view.covered, start, end),
            last_uncovered(&view.covered, start, end),
        ) {
            (Some(first), Some(last)) => Lookup::Gap { first, last },
            _ => Lookup::Known,
        }
    })
}

fn first_uncovered(covered: &[(u64, u64)], start: u64, end: u64) -> Option<u64> {
    let mut line = start;
    for &(from, to) in covered {
        if to < line {
            continue;
        }
        if from > line {
            break;
        }
        line = to.saturating_add(1);
        if line > end {
            return None;
        }
    }
    Some(line)
}

fn last_uncovered(covered: &[(u64, u64)], start: u64, end: u64) -> Option<u64> {
    let mut line = end;
    for &(from, to) in covered.iter().rev() {
        if from > line {
            continue;
        }
        if to < line {
            break;
        }
        line = from.saturating_sub(1);
        if line < start {
            return None;
        }
    }
    Some(line)
}

pub(crate) fn record(scope: &str, path: &Path, digest: [u8; 32], first: u64, last: u64) {
    with_scope(scope, |scope| {
        let view = scope
            .files
            .entry(path.to_path_buf())
            .or_insert_with(|| FileView {
                digest,
                covered: Vec::new(),
            });
        if view.digest != digest {
            view.digest = digest;
            view.covered.clear();
        }
        view.covered.push((first, last));
        view.covered.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(view.covered.len());
        for &(from, to) in &view.covered {
            match merged.last_mut() {
                Some(previous) if from <= previous.1.saturating_add(1) => {
                    previous.1 = previous.1.max(to);
                }
                _ => merged.push((from, to)),
            }
        }
        view.covered = merged;
    });
}

pub(crate) fn repeated_output(scope: &str, key: String, output: &str) -> bool {
    let digest = content_digest(output);
    with_scope(scope, |scope| {
        scope.outputs.insert(key, digest) == Some(digest)
    })
}

pub(crate) fn invalidate(path: &Path) {
    let mut scopes = scopes().lock().unwrap_or_else(PoisonError::into_inner);
    for scope in scopes.values_mut() {
        scope.files.remove(path);
    }
}

pub fn forget_scope(scope: &str) {
    scopes()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(scope);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Lookup, forget_scope, invalidate, lookup, record, repeated_output};

    const DIGEST: [u8; 32] = [1; 32];

    #[test]
    fn an_unseen_file_is_a_gap_over_the_whole_request() {
        assert_eq!(
            lookup("cache-unseen", Path::new("a"), DIGEST, 5, 9),
            Lookup::Gap { first: 5, last: 9 }
        );
        forget_scope("cache-unseen");
    }

    #[test]
    fn covered_lines_are_trimmed_from_either_end_and_fully_covered_reads_are_known() {
        let scope = "cache-ranges";
        let path = Path::new("a");
        record(scope, path, DIGEST, 1, 100);
        assert_eq!(lookup(scope, path, DIGEST, 20, 80), Lookup::Known);
        assert_eq!(
            lookup(scope, path, DIGEST, 50, 150),
            Lookup::Gap {
                first: 101,
                last: 150
            }
        );
        record(scope, path, DIGEST, 201, 300);
        assert_eq!(
            lookup(scope, path, DIGEST, 150, 250),
            Lookup::Gap {
                first: 150,
                last: 200
            }
        );
        record(scope, path, DIGEST, 101, 200);
        assert_eq!(lookup(scope, path, DIGEST, 1, 300), Lookup::Known);
        forget_scope(scope);
    }

    #[test]
    fn a_changed_digest_or_an_invalidated_path_forgets_the_coverage() {
        let scope = "cache-changed";
        let path = Path::new("changed");
        record(scope, path, DIGEST, 1, 10);
        assert_eq!(
            lookup(scope, path, [2; 32], 1, 10),
            Lookup::Gap { first: 1, last: 10 }
        );
        record(scope, path, DIGEST, 1, 10);
        assert_eq!(lookup(scope, path, DIGEST, 1, 10), Lookup::Known);
        invalidate(path);
        assert_eq!(
            lookup(scope, path, DIGEST, 1, 10),
            Lookup::Gap { first: 1, last: 10 }
        );
        forget_scope(scope);
    }

    #[test]
    fn scopes_do_not_share_coverage() {
        record("cache-one", Path::new("shared"), DIGEST, 1, 10);
        assert_eq!(
            lookup("cache-two", Path::new("shared"), DIGEST, 1, 10),
            Lookup::Gap { first: 1, last: 10 }
        );
        forget_scope("cache-one");
        forget_scope("cache-two");
    }

    #[test]
    fn only_an_identical_latest_output_counts_as_repeated() {
        let scope = "cache-output";
        assert!(!repeated_output(scope, "grep".into(), "first"));
        assert!(repeated_output(scope, "grep".into(), "first"));
        assert!(!repeated_output(scope, "grep".into(), "second"));
        assert!(!repeated_output(scope, "grep".into(), "first"));
        forget_scope(scope);
    }
}
