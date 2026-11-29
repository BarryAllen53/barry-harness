use std::path::{Component, Path, PathBuf, Prefix};

use bh_types::ErrorCode;

#[derive(Debug, PartialEq, Eq)]
pub struct ToolError {
    pub code: ErrorCode,
    pub message: String,
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

const LINK_HOPS: usize = 8;

pub fn resolve(root: &Path, raw: &str) -> Result<PathBuf, ToolError> {
    if raw.trim().is_empty() {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "a path is required",
        ));
    }
    if raw.contains('\0') {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            "the path contains a null byte",
        ));
    }
    let candidate = Path::new(raw);
    if names_another_volume(root, candidate) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!("{raw} points outside the project folder"),
        ));
    }
    let root = root.canonicalize().map_err(|error| {
        ToolError::new(
            ErrorCode::InvalidRequest,
            format!("the project folder cannot be read: {error}"),
        )
    })?;
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    if leaves_through_a_link(&joined, LINK_HOPS) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!("{raw} goes through a link that points outside this computer"),
        ));
    }
    let resolved = resolve_allow_missing(&joined)?;
    if !resolved.starts_with(&root) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!("{raw} points outside the project folder"),
        ));
    }
    Ok(resolved)
}

fn names_another_volume(root: &Path, candidate: &Path) -> bool {
    names_a_share(candidate) && !candidate.starts_with(root)
}

fn names_a_share(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => false,
        Prefix::Verbatim(name) => !name.to_string_lossy().starts_with("Volume{"),
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(_) => true,
    }
}

fn leaves_through_a_link(path: &Path, hops: usize) -> bool {
    for ancestor in path.ancestors() {
        let is_link = std::fs::symlink_metadata(ancestor)
            .is_ok_and(|metadata| metadata.file_type().is_symlink());
        if !is_link {
            continue;
        }
        let Ok(target) = std::fs::read_link(ancestor) else {
            return true;
        };
        if link_leaves_the_computer(ancestor, &target)
            || hops == 0
            || leaves_through_a_link(&link_target(ancestor, &target), hops - 1)
        {
            return true;
        }
    }
    false
}

fn link_target(link: &Path, target: &Path) -> PathBuf {
    if target.is_absolute() || target.has_root() || names_a_share(target) {
        return target.to_path_buf();
    }
    link.parent()
        .map_or_else(|| target.to_path_buf(), |parent| parent.join(target))
}

pub(crate) fn link_leaves_the_computer(link: &Path, target: &Path) -> bool {
    names_a_share(&link_target(link, target))
}

fn resolve_allow_missing(path: &Path) -> Result<PathBuf, ToolError> {
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(mut resolved) = current.canonicalize() {
            while let Some(part) = missing.pop() {
                resolved.push(part);
            }
            return Ok(resolved);
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                current = parent.to_path_buf();
            }
            _ => {
                return Err(ToolError::new(
                    ErrorCode::InvalidRequest,
                    "the path cannot be resolved",
                ));
            }
        }
    }
}
