use std::{path::Path, time::Duration};

use bh_tools::{Shell, ToolContext};
use serde_json::{Value, json};
use tauri::Manager;
use tokio_util::sync::CancellationToken;

use crate::commands::AppState;

const INTERVAL: Duration = Duration::from_hours(6);
const SESSION: &str = "maintenance";

pub fn spawn(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(INTERVAL);
        loop {
            ticker.tick().await;
            let outcome = pass(&app).await;
            match outcome {
                Ok(()) => {}
                Err(reason) => tracing::info!(%reason, "automatic dependency update skipped"),
            }
        }
    });
}

async fn pass(app: &tauri::AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let settings = state.settings();
    bh_tools::set_enabled(settings.elevated_shell);
    if !settings.auto_update {
        return Err("the setting is off".to_owned());
    }
    let project_id = settings
        .active_project
        .as_deref()
        .ok_or_else(|| "no project is selected".to_owned())?;
    let entry = settings
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .ok_or_else(|| "the selected project is gone".to_owned())?;
    let root = Path::new(&entry.path);
    if !root.is_dir() {
        return Err("the project folder cannot be read".to_owned());
    }
    let context = ToolContext {
        session: SESSION,
        scope: SESSION,
        root,
        shell: Shell::parse(&settings.shell),
        cancel: CancellationToken::new(),
        output: None,
    };
    let status = run("git_status", &context, json!({})).await?;
    if !changed_paths(&status).is_empty() {
        return Err("the working tree has changes".to_owned());
    }
    let _ = run("deps_update", &context, json!({})).await?;
    let after = changed_paths(&run("git_status", &context, json!({})).await?);
    if after.is_empty() {
        tracing::info!(project = %entry.name, "dependencies are already current");
        return Ok(());
    }
    if !after.iter().all(|path| is_dependency_file(path)) {
        return Err("other files changed during the update".to_owned());
    }
    let branch = format!("barry/auto-deps-{}", stamp());
    run(
        "git_checkout",
        &context,
        json!({ "branch": branch, "create": true }),
    )
    .await?;
    run("git_add", &context, json!({ "all": true })).await?;
    run(
        "git_commit",
        &context,
        json!({ "message": "chore: update dependencies" }),
    )
    .await?;
    run(
        "git_push",
        &context,
        json!({ "remote": "origin", "branch": branch }),
    )
    .await?;
    let pull_request = run(
        "gh_pr_create",
        &context,
        json!({
            "title": "chore: update dependencies",
            "body": "Automated dependency update opened by Barry Harness. Review the lockfile changes before merging.",
            "draft": true
        }),
    )
    .await;
    match pull_request {
        Ok(output) => {
            tracing::info!(project = %entry.name, %output, "automatic dependency update opened a pull request");
        }
        Err(reason) => tracing::warn!(
            project = %entry.name,
            branch,
            %reason,
            "the update branch was pushed without a pull request"
        ),
    }
    Ok(())
}

async fn run(name: &str, context: &ToolContext<'_>, args: Value) -> Result<String, String> {
    let outcome = bh_tools::execute(name, &args.to_string(), context).await;
    if outcome.is_error {
        Err(outcome.content)
    } else {
        Ok(outcome.content)
    }
}

fn changed_paths(status: &str) -> Vec<String> {
    status
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && !line.starts_with("##"))
        .filter_map(|line| {
            let path = line.get(3..).unwrap_or(line).trim();
            let path = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
            (!path.is_empty()).then(|| path.to_owned())
        })
        .collect()
}

fn is_dependency_file(path: &str) -> bool {
    const NAMES: [&str; 11] = [
        "Cargo.lock",
        "Cargo.toml",
        "package-lock.json",
        "package.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "go.mod",
        "go.sum",
        "poetry.lock",
        "requirements.txt",
        "uv.lock",
    ];
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    NAMES.contains(&name)
}

fn stamp() -> String {
    let minutes = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / 60);
    format!("{minutes}")
}

#[cfg(test)]
mod tests {
    use super::{changed_paths, is_dependency_file};

    #[test]
    fn the_branch_header_is_not_a_change() {
        let status = "## main...origin/main\n";
        assert_eq!(changed_paths(status), Vec::<String>::new());
    }

    #[test]
    fn porcelain_lines_name_their_path() {
        let status = "## main\n M Cargo.lock\n?? new.rs\n";
        assert_eq!(changed_paths(status), ["Cargo.lock", "new.rs"]);
    }

    #[test]
    fn only_lockfiles_and_manifests_count_as_dependency_changes() {
        assert!(is_dependency_file("Cargo.lock"));
        assert!(is_dependency_file("sub/package-lock.json"));
        assert!(!is_dependency_file("src/main.rs"));
    }
}
