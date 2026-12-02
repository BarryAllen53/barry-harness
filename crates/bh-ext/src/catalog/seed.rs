use std::{fs, future::Future, path::Path};

use super::{CatalogEntry, InstallError, MANIFEST_DIR, entries, status};

const STATE_FILE: &str = ".first-run.json";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub installed: Vec<&'static str>,
    pub offline: Vec<&'static str>,
}

pub async fn run<Install, Pending>(global: &Path, install: Install) -> Report
where
    Install: Fn(&'static CatalogEntry) -> Pending,
    Pending: Future<Output = Result<String, InstallError>>,
{
    let mut settled = read_settled(global);
    let mut report = Report::default();
    for entry in entries().iter().filter(|entry| entry.recommended) {
        if settled.iter().any(|id| id == entry.id) {
            continue;
        }
        if status(entry, global).installed {
            tracing::info!(id = entry.id, "recommended entry is already installed");
        } else {
            match install(entry).await {
                Ok(_) => report.installed.push(entry.id),
                Err(error) if error.is_offline() => {
                    report.offline.push(entry.id);
                    continue;
                }
                Err(error) if error.is_too_large() => continue,
                Err(_) => {}
            }
        }
        settled.push(entry.id.to_owned());
        write_settled(global, &settled);
    }
    report
}

fn state_path(global: &Path) -> std::path::PathBuf {
    global.join(MANIFEST_DIR).join(STATE_FILE)
}

fn read_settled(global: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(state_path(global)) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!(%error, "the first run record is unreadable and was ignored");
            Vec::new()
        }
    }
}

fn write_settled(global: &Path, settled: &[String]) {
    let path = state_path(global);
    let temporary = path.with_extension("json.tmp");
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| {
            fs::write(
                &temporary,
                serde_json::to_string(settled).unwrap_or_default(),
            )
        })
        .and_then(|()| fs::rename(&temporary, &path));
    if let Err(error) = written {
        tracing::warn!(%error, path = %path.display(), "the first run record could not be saved");
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        path::{Path, PathBuf},
    };

    use super::{Report, run};
    use crate::catalog::{InstallError, entries, write_manifest};

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bh-ext-seed-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&path).ok();
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn recommended() -> Vec<&'static str> {
        entries()
            .iter()
            .filter(|entry| entry.recommended)
            .map(|entry| entry.id)
            .collect()
    }

    fn mark_installed(global: &Path, id: &str) {
        std::fs::create_dir_all(global.join("skills").join(id)).unwrap();
        std::fs::write(global.join("skills").join(id).join("SKILL.md"), "body").unwrap();
        write_manifest(global, id, &[id.to_owned()]).unwrap();
    }

    #[tokio::test]
    async fn every_recommended_entry_is_installed_once_and_never_again() {
        let global = scratch("once");
        let calls = RefCell::new(Vec::new());
        let first = run(&global, |entry| {
            calls.borrow_mut().push(entry.id);
            async { Ok("done".to_owned()) }
        })
        .await;
        assert_eq!(first.installed, recommended());
        assert_eq!(first.offline, Vec::<&str>::new());
        let second = run(&global, |entry| {
            calls.borrow_mut().push(entry.id);
            async { Ok("done".to_owned()) }
        })
        .await;
        assert_eq!(second, Report::default());
        assert_eq!(calls.borrow().len(), recommended().len());
        std::fs::remove_dir_all(global).ok();
    }

    #[tokio::test]
    async fn an_entry_that_is_already_installed_is_skipped() {
        let global = scratch("skip");
        mark_installed(&global, "ponytail");
        let calls = RefCell::new(Vec::new());
        let report = run(&global, |entry| {
            calls.borrow_mut().push(entry.id);
            async { Ok("done".to_owned()) }
        })
        .await;
        assert!(!calls.borrow().contains(&"ponytail"));
        assert!(!report.installed.contains(&"ponytail"));
        std::fs::remove_dir_all(global).ok();
    }

    #[tokio::test]
    async fn a_removed_entry_is_not_installed_again() {
        let global = scratch("removed");
        run(&global, |_| async { Ok("done".to_owned()) }).await;
        let calls = RefCell::new(0);
        run(&global, |_| {
            *calls.borrow_mut() += 1;
            async { Ok("done".to_owned()) }
        })
        .await;
        assert_eq!(*calls.borrow(), 0);
        std::fs::remove_dir_all(global).ok();
    }

    #[tokio::test]
    async fn an_offline_failure_is_retried_on_the_next_run() {
        let global = scratch("offline");
        let report = run(&global, |entry| async move {
            Err(InstallError::Offline { name: entry.name })
        })
        .await;
        assert_eq!(report.installed, Vec::<&str>::new());
        assert_eq!(report.offline, recommended());
        let retry = run(&global, |_| async { Ok("done".to_owned()) }).await;
        assert_eq!(retry.installed, recommended());
        std::fs::remove_dir_all(global).ok();
    }

    #[tokio::test]
    async fn an_oversized_download_is_retried_on_the_next_launch_only() {
        let global = scratch("large");
        let first = run(&global, |entry| async move {
            Err(InstallError::TooLarge {
                name: entry.name,
                detail: "big".to_owned(),
            })
        })
        .await;
        assert_eq!(first, Report::default());
        let calls = RefCell::new(0);
        let second = run(&global, |_| {
            *calls.borrow_mut() += 1;
            async { Ok("done".to_owned()) }
        })
        .await;
        assert_eq!(*calls.borrow(), recommended().len());
        assert_eq!(second.installed, recommended());
        std::fs::remove_dir_all(global).ok();
    }

    #[tokio::test]
    async fn the_record_is_written_without_a_temporary_file_left_over() {
        let global = scratch("atomic");
        run(&global, |_| async { Ok("done".to_owned()) }).await;
        let names: Vec<String> = std::fs::read_dir(global.join(".bh-catalog"))
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|item| item.file_name().into_string().ok())
            .collect();
        assert_eq!(names, vec![".first-run.json".to_owned()]);
        std::fs::remove_dir_all(global).ok();
    }

    #[tokio::test]
    async fn a_lasting_failure_is_not_retried() {
        let global = scratch("lasting");
        let report = run(&global, |entry| async move {
            Err(InstallError::Failed {
                name: entry.name,
                detail: "broken".to_owned(),
            })
        })
        .await;
        assert_eq!(report, Report::default());
        let calls = RefCell::new(0);
        run(&global, |_| {
            *calls.borrow_mut() += 1;
            async { Ok("done".to_owned()) }
        })
        .await;
        assert_eq!(*calls.borrow(), 0);
        std::fs::remove_dir_all(global).ok();
    }
}
