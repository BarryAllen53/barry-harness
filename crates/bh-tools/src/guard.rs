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
    let shared = matches!(
        candidate.components().next(),
        Some(Component::Prefix(prefix))
            if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    );
    shared && !candidate.starts_with(root)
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
