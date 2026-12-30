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

impl std::fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ToolError {}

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
    #[cfg(windows)]
    {
        validate_volume_prefix(root)?;
        validate_volume_prefix(candidate)?;
    }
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
    let resolved = plain(&resolve_allow_missing(&joined)?);
    if !resolved.starts_with(plain(&root)) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            format!("{raw} points outside the project folder"),
        ));
    }
    Ok(resolved)
}

pub fn external(raw: &str) -> Result<PathBuf, ToolError> {
    if raw.trim().is_empty() {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "an absolute path is required",
        ));
    }
    if raw.contains('\0') {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            "the path contains a null byte",
        ));
    }
    let candidate = Path::new(raw);
    if !candidate.is_absolute() {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            "read_external needs an absolute path; use read_file for project files",
        ));
    }
    #[cfg(windows)]
    validate_volume_prefix(candidate)?;
    if names_a_share(candidate) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            "network and device paths cannot be read",
        ));
    }
    if leaves_through_a_link(candidate, LINK_HOPS) {
        return Err(ToolError::new(
            ErrorCode::PolicyDenied,
            "the path goes through a link that points outside this computer",
        ));
    }
    resolve_allow_missing(candidate).map(|path| plain(&path))
}

pub(crate) fn plain(path: &Path) -> PathBuf {
    use std::path::Prefix;

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path.to_path_buf();
    };
    match prefix.kind() {
        Prefix::VerbatimDisk(drive) => {
            let mut plain = PathBuf::from(format!("{}:\\", drive as char));
            plain.extend(components);
            plain
        }
        Prefix::VerbatimUNC(server, share) => {
            let mut plain = PathBuf::from(format!(
                "\\\\{}\\{}",
                server.to_string_lossy(),
                share.to_string_lossy()
            ));
            plain.extend(components);
            plain
        }
        _ => path.to_path_buf(),
    }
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
        match current.canonicalize() {
            Ok(mut resolved) => {
                if !missing.is_empty() && !resolved.is_dir() {
                    return Err(ToolError::new(
                        ErrorCode::PolicyDenied,
                        "a path component is not a directory",
                    ));
                }
                while let Some(part) = missing.pop() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && matches!(current.symlink_metadata(), Err(meta) if meta.kind() == std::io::ErrorKind::NotFound) =>
                {}
            Err(_) => {
                return Err(ToolError::new(
                    ErrorCode::PolicyDenied,
                    "the path cannot be safely resolved",
                ));
            }
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                current = parent.to_path_buf();
            }
            _ => {
                return Err(ToolError::new(
                    ErrorCode::InvalidRequest,
                    "the path cannot be resolved; Windows does not allow : * ? \" < > | in names",
                ));
            }
        }
    }
}

#[cfg(windows)]
fn validate_volume_prefix(path: &Path) -> Result<(), ToolError> {
    use std::path::{Component, Prefix};

    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::Verbatim(name) = prefix.kind()
    {
        let valid = name.to_str().is_some_and(|name| {
            let bytes = name.as_bytes();
            bytes.len() == 44
                && bytes[..7].eq_ignore_ascii_case(b"Volume{")
                && bytes[43] == b'}'
                && bytes[7..43].iter().enumerate().all(|(index, byte)| {
                    if matches!(index, 8 | 13 | 18 | 23) {
                        *byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                })
        });
        if !valid {
            return Err(ToolError::new(
                ErrorCode::PolicyDenied,
                "the verbatim path must name a volume with a valid GUID",
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use bh_types::ErrorCode;

    use super::{resolve, validate_volume_prefix};

    #[test]
    fn canonical_volume_guids_and_standard_paths_pass_format_validation() {
        for path in [
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\file.txt",
            r"\\?\volume{01234567-89AB-CDEF-0123-456789ABCDEF}\file.txt",
            r"\\?\C:\project\file.txt",
            r"\\?\UNC\server\share\file.txt",
            r"C:\project\file.txt",
            r"notes\today.md",
        ] {
            assert!(
                validate_volume_prefix(std::path::Path::new(path)).is_ok(),
                "{path}"
            );
        }
    }

    #[test]
    fn a_malformed_volume_root_is_denied_before_filesystem_access() {
        let error =
            resolve(std::path::Path::new(r"\\?\Volume{bad}\project"), "file.txt").unwrap_err();
        assert_eq!(error.code, ErrorCode::PolicyDenied);
    }

    #[test]
    fn malformed_volume_guids_are_denied_before_filesystem_access() {
        let root = std::env::temp_dir();
        for name in [
            "Volume{}",
            "Volume{not-a-guid}",
            "Volume{00000000-0000-0000-0000-00000000000}",
            "Volume{00000000000000000000000000000000}",
            "Volume{00000000-0000-0000-0000-00000000000g}",
            "Volume{00000000_0000-0000-0000-000000000000}",
            "Volume{00000000-0000-0000-0000-000000000000}extra",
            "Volume{００００００００-0000-0000-0000-000000000000}",
        ] {
            let path = format!(r"\\?\{name}\file.txt");
            let error = resolve(&root, &path).unwrap_err();
            assert_eq!(error.code, ErrorCode::PolicyDenied, "{path}");
        }
    }
}
