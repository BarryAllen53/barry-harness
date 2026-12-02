use std::{
    fs,
    io::{self, Cursor, Read},
    path::{Component, Path, PathBuf},
    time::Duration,
};

use zip::ZipArchive;

const MAX_ARCHIVE_BYTES: usize = 200 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 500 * 1024 * 1024;
const MAX_FILES: usize = 50_000;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub enum ArchiveError {
    Unreachable(String),
    Rejected(String),
    TooLarge(String),
    Invalid(String),
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(detail)
            | Self::Rejected(detail)
            | Self::TooLarge(detail)
            | Self::Invalid(detail) => formatter.write_str(detail),
        }
    }
}

pub async fn download(url: &str) -> Result<Vec<u8>, ArchiveError> {
    let client = reqwest::Client::builder()
        .user_agent("barry-harness")
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(|error| ArchiveError::Invalid(format!("the http client cannot start: {error}")))?;
    let mut response =
        client.get(url).send().await.map_err(|error| {
            ArchiveError::Unreachable(format!("{url} cannot be reached: {error}"))
        })?;
    let status = response.status();
    if !status.is_success() {
        let detail = format!("{url} answered with {status}");
        return Err(if status.is_server_error() || status.as_u16() == 429 {
            ArchiveError::Unreachable(detail)
        } else {
            ArchiveError::Rejected(detail)
        });
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ArchiveError::Unreachable(format!("{url} stopped sending: {error}")))?
    {
        if bytes.len() + chunk.len() > MAX_ARCHIVE_BYTES {
            return Err(ArchiveError::TooLarge(format!(
                "{url} is larger than {} MiB",
                MAX_ARCHIVE_BYTES / 1024 / 1024
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub fn extract_folder(
    bytes: &[u8],
    repo_path: &str,
    destination: &Path,
) -> Result<usize, ArchiveError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| ArchiveError::Invalid(format!("the archive cannot be read: {error}")))?;
    if archive.len() > MAX_FILES {
        return Err(ArchiveError::TooLarge(format!(
            "the archive holds more than {MAX_FILES} entries"
        )));
    }
    let prefix: PathBuf = Path::new(repo_path).components().collect();
    let mut budget = MAX_UNPACKED_BYTES;
    let mut written = 0;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| {
            ArchiveError::Invalid(format!("entry {index} is unreadable: {error}"))
        })?;
        let Ok(name) = file.name().map(std::borrow::Cow::into_owned) else {
            tracing::warn!(
                index,
                "an archive entry with an unreadable name was skipped"
            );
            continue;
        };
        let Some(relative) = safe_relative(&name) else {
            tracing::warn!(entry = %name, "an unsafe archive entry was skipped");
            continue;
        };
        let Ok(inside) = relative.strip_prefix(&prefix) else {
            continue;
        };
        if inside.as_os_str().is_empty() || file.is_symlink() {
            continue;
        }
        let target = destination.join(inside);
        if file.is_dir() {
            create_dir(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            create_dir(parent)?;
        }
        let mut output = fs::File::create(&target).map_err(|error| {
            ArchiveError::Invalid(format!("{} cannot be written: {error}", target.display()))
        })?;
        let copied =
            io::copy(&mut file.by_ref().take(budget + 1), &mut output).map_err(|error| {
                ArchiveError::Invalid(format!("{name} cannot be unpacked: {error}"))
            })?;
        if copied > budget {
            return Err(ArchiveError::TooLarge(format!(
                "the archive unpacks to more than {} MiB",
                MAX_UNPACKED_BYTES / 1024 / 1024
            )));
        }
        budget -= copied;
        written += 1;
    }
    Ok(written)
}

fn create_dir(path: &Path) -> Result<(), ArchiveError> {
    fs::create_dir_all(path).map_err(|error| {
        ArchiveError::Invalid(format!("{} cannot be created: {error}", path.display()))
    })
}

fn safe_relative(name: &str) -> Option<PathBuf> {
    if name.contains('\\') || name.contains(':') {
        return None;
    }
    let mut components = Path::new(name).components();
    let mut result = PathBuf::new();
    match components.next()? {
        Component::Normal(_) => {}
        _ => return None,
    }
    for component in components {
        match component {
            Component::Normal(part) if !is_reserved_device_name(part) => result.push(part),
            _ => return None,
        }
    }
    Some(result)
}

fn is_reserved_device_name(part: &std::ffi::OsStr) -> bool {
    let Some(text) = part.to_str() else {
        return true;
    };
    let stem = text.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.ends_with(|digit: char| ('1'..='9').contains(&digit)))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    use super::{ArchiveError, extract_folder, safe_relative};

    fn build(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, body) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("bh-ext-archive-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn only_the_requested_folder_is_unpacked_without_the_archive_root() {
        let bytes = build(&[
            ("repo-HEAD/skills/alpha/SKILL.md", "alpha"),
            ("repo-HEAD/skills/alpha/notes/more.md", "more"),
            ("repo-HEAD/docs/readme.md", "docs"),
        ]);
        let destination = scratch("folder");
        let written = extract_folder(&bytes, "skills", &destination).unwrap();
        assert_eq!(written, 2);
        assert_eq!(
            std::fs::read_to_string(destination.join("alpha/SKILL.md")).unwrap(),
            "alpha"
        );
        assert!(destination.join("alpha/notes/more.md").is_file());
        assert!(!destination.join("docs").exists());
        std::fs::remove_dir_all(destination).ok();
    }

    #[test]
    fn a_nested_repo_path_is_matched_component_wise() {
        let bytes = build(&[
            ("repo-HEAD/.kilocode/skills/gsd/SKILL.md", "gsd"),
            ("repo-HEAD/.kilocode/skills-other/x/SKILL.md", "other"),
        ]);
        let destination = scratch("nested");
        extract_folder(&bytes, ".kilocode/skills", &destination).unwrap();
        assert!(destination.join("gsd/SKILL.md").is_file());
        assert!(!destination.join("x").exists());
        std::fs::remove_dir_all(destination).ok();
    }

    #[test]
    fn an_entry_that_climbs_out_of_the_destination_is_skipped() {
        let bytes = build(&[("repo-HEAD/skills/../../escape.txt", "bad")]);
        let parent = scratch("slip");
        let destination = parent.join("out");
        std::fs::create_dir_all(&destination).unwrap();
        let written = extract_folder(&bytes, "skills", &destination).unwrap();
        assert_eq!(written, 0);
        assert!(!parent.join("escape.txt").exists());
        assert!(!destination.join("escape.txt").exists());
        std::fs::remove_dir_all(parent).ok();
    }

    #[test]
    fn absolute_drive_and_backslash_names_are_unsafe() {
        for name in [
            "/etc/passwd",
            "C:/Windows/x",
            "repo\\..\\x",
            "repo/../x",
            "",
            "repo/C:evil",
            "repo/skills/CON",
            "repo/skills/nul.txt",
            "repo/skills/Com1.md",
            "repo/skills/lpt9",
        ] {
            assert!(safe_relative(name).is_none(), "{name} was accepted");
        }
        assert!(safe_relative("repo/skills/a/SKILL.md").is_some());
        assert!(safe_relative("repo/skills/console/SKILL.md").is_some());
        assert!(safe_relative("repo/skills/com0/SKILL.md").is_some());
    }

    #[test]
    fn bytes_that_are_not_a_zip_are_invalid() {
        let destination = scratch("garbage");
        let outcome = extract_folder(b"not a zip", "skills", &destination);
        assert!(matches!(outcome, Err(ArchiveError::Invalid(_))));
        std::fs::remove_dir_all(destination).ok();
    }
}
