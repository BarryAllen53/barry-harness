use std::path::{Path, PathBuf};

use bh_config::ProjectEntry;
use bh_types::ipc::ErrorEnvelope;
use serde::Serialize;

use crate::{catalog, commands::AppState, errors};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub path: String,
    pub parent: Option<String>,
    pub places: Vec<FolderEntry>,
    pub folders: Vec<FolderEntry>,
}

pub fn places(state: &AppState) -> Vec<FolderEntry> {
    let mut places: Vec<FolderEntry> = Vec::new();
    let mut push = |name: &str, path: PathBuf| {
        let path = path.display().to_string();
        if Path::new(&path).is_dir() && !places.iter().any(|place| place.path == path) {
            places.push(FolderEntry {
                name: name.to_owned(),
                path,
            });
        }
    };
    if let Some(home) = home_directory() {
        push("Home", home.clone());
        for (name, folder) in [
            ("Desktop", "Desktop"),
            ("Documents", "Documents"),
            ("Downloads", "Downloads"),
        ] {
            push(name, home.join(folder));
        }
    }
    for drive in drives() {
        let name = drive.display().to_string();
        push(name.trim_end_matches('\\'), drive);
    }
    for project in state.settings().projects {
        push(&project.name, PathBuf::from(project.path));
    }
    places
}

pub fn list(state: &AppState, path: Option<String>) -> Result<FolderListing, ErrorEnvelope> {
    let requested = path
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty());
    let target = match requested {
        Some(path) => PathBuf::from(path),
        None => home_directory()
            .or_else(|| drives().into_iter().next())
            .ok_or_else(|| invalid("No folder could be opened on this computer."))?,
    };
    if !target.is_dir() {
        return Err(invalid("That folder does not exist any more."));
    }
    let mut folders: Vec<FolderEntry> = std::fs::read_dir(&target)
        .map_err(|_| invalid("That folder cannot be opened."))?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| FolderEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: entry.path().display().to_string(),
        })
        .collect();
    folders.sort_by_key(|folder| folder.name.to_lowercase());
    let parent = target
        .parent()
        .filter(|parent| *parent != target && !parent.as_os_str().is_empty())
        .map(|parent| parent.display().to_string());
    Ok(FolderListing {
        path: target.display().to_string(),
        parent,
        places: places(state),
        folders,
    })
}

pub fn add_project(state: &AppState, path: &str) -> Result<ProjectEntry, ErrorEnvelope> {
    let directory = PathBuf::from(path.trim());
    if !directory.is_dir() {
        return Err(invalid("Choose a folder that exists on this computer."));
    }
    let directory = directory.canonicalize().unwrap_or(directory);
    let mut settings = state.settings();
    let picked = catalog::add_project(&mut settings, &directory);
    state.replace_settings(settings)?;
    Ok(picked)
}

fn home_directory() -> Option<PathBuf> {
    ["USERPROFILE", "HOME"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|path| path.is_dir())
}

#[cfg(windows)]
fn drives() -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter))))
        .filter(|drive| drive.is_dir())
        .collect()
}

#[cfg(not(windows))]
fn drives() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

fn invalid(message: &str) -> ErrorEnvelope {
    errors::invalid_request(message, "remote")
}
