use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use bh_ext::plugins::{Plugin, Source};
use bh_types::{
    ToolUseBlock,
    ipc::{ToolDecision, ToolPreview, UiEvent},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{
    Agent, CallOutcome, FrameSink, PermissionMode, RuleVerdict,
    app_config::text,
    app_extensions::{self, Installed},
    decide, effective_rule, emit,
    plugin_files::{LIMITS, Survey, download, openings},
    result,
};

const DENIED: &str = "The user did not allow the install. Nothing was installed.";

pub(super) async fn call(
    agent: &Agent<'_>,
    index: u32,
    call: &ToolUseBlock,
    sink: &impl FrameSink,
) -> CallOutcome {
    let args: Value = serde_json::from_str(call.arguments.as_str()).unwrap_or_default();
    let listing = call.name == "plugin_list";
    let preview = if listing {
        ToolPreview {
            title: "List plugins".to_owned(),
            ..ToolPreview::default()
        }
    } else {
        requested(&args)
    };
    if !emit(
        sink,
        UiEvent::ToolCall {
            index,
            call_id: call.call_id.as_str().to_owned(),
            name: call.name.clone(),
            preview,
        },
    ) {
        return CallOutcome::Stopped;
    }
    let Some(extensions) = agent.extensions else {
        return CallOutcome::Result(result(call, "the extension list is unavailable", true));
    };
    let outcome = if listing {
        Ok(list(extensions, agent.project))
    } else {
        match install(agent, extensions, call, &args, sink).await {
            Some(outcome) => outcome,
            None => return CallOutcome::Stopped,
        }
    };
    match outcome {
        Ok(text) => CallOutcome::Result(result(call, &text, false)),
        Err(message) => CallOutcome::Result(result(call, &message, true)),
    }
}

fn requested(args: &Value) -> ToolPreview {
    let url = text(args, "url");
    let local = text(args, "path");
    ToolPreview {
        title: format!(
            "Install a plugin from {}",
            url.as_deref()
                .or(local.as_deref())
                .unwrap_or("an unknown source")
        ),
        command: url.map(|url| format!("git clone {url}")),
        path: local,
        ..ToolPreview::default()
    }
}

fn list(extensions: &bh_ext::Extensions, project: Option<&Path>) -> String {
    let mut out = String::new();
    for plugin in &extensions.discover(project).plugins {
        let version = if plugin.version.is_empty() {
            "-"
        } else {
            &plugin.version
        };
        let source = match plugin.source {
            Source::Global => "global",
            Source::Project => "project",
            Source::Builtin => "builtin",
        };
        let _ = writeln!(
            out,
            "{} {} [{}] {}",
            plugin.name, version, source, plugin.description
        );
        if let Some(problem) = &plugin.problem {
            let _ = writeln!(out, "    problem: {problem}");
        }
    }
    if out.is_empty() {
        out.push_str("no plugins are installed");
    }
    out
}

enum Origin {
    Web(String),
    Folder(PathBuf),
}

struct Request {
    origin: Origin,
    source: Source,
    name: String,
    target: PathBuf,
    skill_target: PathBuf,
    staging: PathBuf,
}

impl Request {
    fn read(global: &Path, project: Option<&Path>, args: &Value) -> Result<Self, String> {
        let url = text(args, "url");
        let local = text(args, "path");
        let name = text(args, "name")
            .or_else(|| url.as_deref().or(local.as_deref()).and_then(folder_name));
        let origin = match (url, local) {
            (Some(url), None) => {
                if !["https://", "http://", "ssh://", "git@"]
                    .iter()
                    .any(|scheme| url.starts_with(scheme))
                {
                    return Err(
                        "the url must start with https://, http://, ssh:// or git@".to_owned()
                    );
                }
                Origin::Web(url)
            }
            (None, Some(local)) => {
                let folder =
                    project.map_or_else(|| PathBuf::from(&local), |root| root.join(&local));
                if !folder.is_dir() {
                    return Err(format!("{local} is not a folder"));
                }
                Origin::Folder(folder)
            }
            _ => return Err("give either url or path, not both and not neither".to_owned()),
        };
        let (base, source) = if args["scope"] == "project" {
            let project = project.ok_or("open a project before installing a project plugin")?;
            (project.join(".barry"), Source::Project)
        } else {
            (global.to_owned(), Source::Global)
        };
        let name = name.ok_or("the plugin name could not be derived; pass name")?;
        if !name.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        }) {
            return Err("the plugin name must be lowercase letters, digits or dashes".to_owned());
        }
        let target = base.join("plugins").join(&name);
        if target.exists() {
            return Err(format!("{} already exists", target.display()));
        }
        Ok(Self {
            origin,
            source,
            target,
            skill_target: base.join("skills").join(&name),
            staging: base.join("staging"),
            name,
        })
    }
}

struct Staged {
    shelf: PathBuf,
    folder: PathBuf,
}

impl Staged {
    fn new(staging: &Path, name: &str) -> Result<Self, String> {
        let shelf = staging.join(format!("{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&shelf)
            .map_err(|error| format!("{} cannot be created: {error}", shelf.display()))?;
        Ok(Self {
            folder: shelf.join(name),
            shelf,
        })
    }

    async fn activate(&self, destination: &Path) -> Result<(), String> {
        if destination.exists() {
            return Err(format!("{} already exists", destination.display()));
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{} cannot be created: {error}", parent.display()))?;
        }
        let mut attempts = 0;
        loop {
            match std::fs::rename(&self.folder, destination) {
                Ok(()) => return Ok(()),
                Err(_) if attempts < 10 && !destination.exists() => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(error) => {
                    return Err(format!(
                        "{} cannot be created: {error}",
                        destination.display()
                    ));
                }
            }
        }
    }
}

fn clear(shelf: &Path) -> bool {
    let cleared = std::fs::remove_dir_all(shelf).is_ok() || !shelf.exists();
    if cleared && let Some(staging) = shelf.parent() {
        let _ = std::fs::remove_dir(staging);
    }
    cleared
}

impl Drop for Staged {
    fn drop(&mut self) {
        if clear(&self.shelf) {
            return;
        }
        let leftover = self.shelf.clone();
        std::thread::spawn(move || {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(500));
                if clear(&leftover) {
                    return;
                }
            }
            tracing::warn!(path = %leftover.display(), "a downloaded plugin could not be deleted");
        });
    }
}

async fn install(
    agent: &Agent<'_>,
    extensions: &bh_ext::Extensions,
    call: &ToolUseBlock,
    args: &Value,
    sink: &impl FrameSink,
) -> Option<Result<String, String>> {
    if agent.permission == PermissionMode::Deny
        || effective_rule(agent, call) == Some(RuleVerdict::Deny)
    {
        return Some(Err(DENIED.to_owned()));
    }
    let request = match Request::read(extensions.global(), agent.project, args) {
        Ok(request) => request,
        Err(message) => return Some(Err(message)),
    };
    if let Origin::Web(url) = &request.origin
        && let Err(reason) = bh_tools::public_socket_addresses(url).await
    {
        let preview = ToolPreview {
            title: format!("Download {url} to see what it contains"),
            command: Some(format!("git clone {url}")),
            note: Some(format!(
                "Barry could not confirm that this is a public web address: {reason}. This step only downloads the files so you can see what is inside. Nothing runs and nothing is installed. A second card then asks before anything is switched on."
            )),
            ..ToolPreview::default()
        };
        if decide(agent, call, &preview, sink).await? == ToolDecision::Deny {
            return Some(Err(DENIED.to_owned()));
        }
    }
    let staged = match Staged::new(&request.staging, &request.name) {
        Ok(staged) => staged,
        Err(message) => return Some(Err(message)),
    };
    let fetched = fetch(&request.origin, &staged.folder, &agent.cancel).await;
    if agent.cancel.is_cancelled() {
        return None;
    }
    let found = match fetched.and_then(|()| Contents::read(&request, &staged.folder)) {
        Ok(found) => found,
        Err(message) => return Some(Err(message)),
    };
    if let Err(message) = found.unused_name(extensions, agent.project) {
        return Some(Err(message));
    }
    if decide(agent, call, &found.card(&request, &staged.folder), sink).await? == ToolDecision::Deny
    {
        return Some(Err(DENIED.to_owned()));
    }
    Some(finish(agent, &request, &staged, &found).await)
}

async fn finish(
    agent: &Agent<'_>,
    request: &Request,
    staged: &Staged,
    shown: &Contents,
) -> Result<String, String> {
    if Survey::of(&staged.folder)?.digest != shown.digest {
        return Err(
            "The downloaded files changed while the user was deciding, so nothing was installed."
                .to_owned(),
        );
    }
    staged.activate(&shown.destination).await?;
    let installed = if shown.plugin.is_some() {
        Installed::Plugin
    } else {
        Installed::Skill(shown.destination.clone())
    };
    app_extensions::after_install(agent, &request.name, &shown.destination, installed).await
}

struct Contents {
    text: String,
    digest: Vec<u8>,
    destination: PathBuf,
    plugin: Option<Plugin>,
}

impl Contents {
    fn read(request: &Request, folder: &Path) -> Result<Self, String> {
        if !app_extensions::adapt(folder, &request.name, &request.target)? {
            if request.skill_target.exists() {
                return Err(format!("{} already exists", request.skill_target.display()));
            }
            let files = Survey::of(folder)?;
            let texts = openings(folder, &with_model_files(folder.join("SKILL.md")))?;
            return Ok(Self {
                text: format!("Skills: {}\n{}{texts}", request.name, files.list()),
                digest: files.digest,
                destination: request.skill_target.clone(),
                plugin: None,
            });
        }
        let files = Survey::of(folder)?;
        let plugin = bh_ext::plugins::read_manifest(folder, request.source)
            .ok_or("plugin.json cannot be read, so nothing was installed")?;
        let mut paths = plugin.instructions.clone();
        paths.extend(
            bh_ext::skills::in_plugin(&plugin)
                .into_iter()
                .flat_map(|skill| with_model_files(skill.path)),
        );
        let texts = openings(folder, &paths)?;
        Ok(Self {
            text: format!(
                "{}\n{}{texts}",
                app_extensions::contents(&plugin),
                files.list()
            ),
            digest: files.digest,
            destination: request.target.clone(),
            plugin: Some(plugin),
        })
    }

    fn unused_name(
        &self,
        extensions: &bh_ext::Extensions,
        project: Option<&Path>,
    ) -> Result<(), String> {
        let Some(plugin) = &self.plugin else {
            return Ok(());
        };
        let taken = extensions.discover(project).plugins.iter().any(|other| {
            other.name == plugin.name
                && !(plugin.source == Source::Project && other.source == Source::Global)
        });
        if taken {
            return Err(format!(
                "A plugin named {} is already installed. Remove it first with plugin_remove.",
                plugin.name
            ));
        }
        Ok(())
    }

    fn card(&self, request: &Request, folder: &Path) -> ToolPreview {
        let origin = match &request.origin {
            Origin::Web(url) => url.clone(),
            Origin::Folder(folder) => folder.display().to_string(),
        };
        let starts = self
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.mcp_servers.iter().any(|server| server.enabled));
        let effect = match (starts, request.source) {
            (false, _) => "It starts no program.",
            (true, Source::Project) => {
                "Servers of a project plugin stay off until you turn them on."
            }
            (true, _) => "The servers start as soon as you allow this, and every time Barry runs.",
        };
        ToolPreview {
            title: format!("Install {} from {origin}", request.name),
            path: Some(self.destination.display().to_string()),
            command: Some(self.text.clone()),
            note: Some(format!(
                "Nothing is active yet. {effect} Skills and instructions tell Barry how to work, so allow this only if you trust the source. Until you decide, the full files are in {}.",
                folder.display()
            )),
            ..ToolPreview::default()
        }
    }
}

async fn fetch(origin: &Origin, folder: &Path, cancel: &CancellationToken) -> Result<(), String> {
    match origin {
        Origin::Folder(source) => {
            let source = source.clone();
            let folder = folder.to_owned();
            let copy = tokio::task::spawn_blocking(move || {
                copy_folder(&source, &folder, &mut CopyBudget { files: 0, bytes: 0 })
            });
            tokio::select! {
                copied = copy => copied.map_err(|error| format!("the installer stopped: {error}"))?,
                () = cancel.cancelled() => Err("the copy was stopped".to_owned()),
            }
        }
        Origin::Web(url) => download(url, folder, cancel, &LIMITS).await,
    }
}

fn with_model_files(skill: PathBuf) -> Vec<PathBuf> {
    let folder = skill.with_file_name(bh_ext::models::FOLDER);
    let mut paths = vec![skill];
    if paths[0].ends_with("SKILL.md") {
        paths.extend(bh_ext::models::files(&folder));
    }
    paths
}

fn folder_name(value: &str) -> Option<String> {
    let trimmed = value.trim_end_matches(['/', '\\']);
    let name = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(".git");
    (!name.is_empty()).then(|| name.to_ascii_lowercase())
}

struct CopyBudget {
    files: usize,
    bytes: u64,
}

fn copy_folder(source: &Path, target: &Path, budget: &mut CopyBudget) -> Result<(), String> {
    std::fs::create_dir_all(target)
        .map_err(|error| format!("{} cannot be created: {error}", target.display()))?;
    for entry in std::fs::read_dir(source)
        .map_err(|error| format!("{} cannot be read: {error}", source.display()))?
    {
        let entry = entry.map_err(|error| format!("a folder entry cannot be read: {error}"))?;
        let kind = entry
            .file_type()
            .map_err(|error| format!("a folder entry cannot be read: {error}"))?;
        if kind.is_symlink() {
            return Err(format!(
                "{} is a symlink; a plugin may not link outside its folder",
                entry.path().display()
            ));
        }
        let destination = target.join(entry.file_name());
        if kind.is_dir() {
            copy_folder(&entry.path(), &destination, budget)?;
            continue;
        }
        let size = entry.metadata().map_or(0, |metadata| metadata.len());
        budget.files += 1;
        budget.bytes = budget.bytes.saturating_add(size);
        if budget.files > 2_000 || budget.bytes > 64 * 1024 * 1024 {
            return Err("the plugin folder is larger than 2000 files or 64 MB".to_owned());
        }
        std::fs::copy(entry.path(), &destination)
            .map_err(|error| format!("{} cannot be copied: {error}", entry.path().display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{Contents, Origin, Request, Staged, fetch};
    use crate::test_dir::TestDir;

    fn git(folder: &std::path::Path, args: &[&str]) {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    #[tokio::test]
    async fn a_downloaded_skill_waits_outside_the_skills_folder() {
        let dir = TestDir::new("bh-staged");
        let root = dir.parent().unwrap();
        let source = root.join("source");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("SKILL.md"), "Text\n").unwrap();
        git(&source, &["init", "-q"]);
        git(&source, &["add", "."]);
        git(&source, &["commit", "-qm", "one"]);
        let global = root.join("global");
        let args = json!({"path": source.to_string_lossy(), "name": "solo"});
        let request = Request::read(&global, None, &args).unwrap();
        let staged = Staged::new(&request.staging, &request.name).unwrap();
        let origin = Origin::Web(source.to_string_lossy().into_owned());
        let cancel = CancellationToken::new();
        fetch(&origin, &staged.folder, &cancel).await.unwrap();
        let found = Contents::read(&request, &staged.folder).unwrap();
        assert!(found.text.starts_with("Skills: solo\nFiles: 1 ("));
        assert!(found.text.ends_with("\n\nSKILL.md\n  | Text"));
        assert!(!found.destination.exists());
        staged.activate(&found.destination).await.unwrap();
        assert!(global.join("skills/solo/SKILL.md").is_file());
        let again = Staged::new(&request.staging, &request.name).unwrap();
        let missing = Origin::Web(root.join("missing").to_string_lossy().into_owned());
        let error = fetch(&missing, &again.folder, &cancel).await.unwrap_err();
        assert!(error.contains("git clone failed"), "{error}");
        assert!(again.activate(&found.destination).await.is_err());
        drop((staged, again));
        assert!(!global.join("staging").exists());
    }

    #[test]
    fn a_wrong_request_is_refused_before_anything_is_downloaded() {
        let dir = TestDir::new("bh-request");
        let root = dir.parent().unwrap();
        std::fs::create_dir_all(root.join("plugins/taken")).unwrap();
        for args in [
            json!({}),
            json!({"url": "https://example.com/a", "path": "a"}),
            json!({"url": "file:///c:/a"}),
            json!({"url": "https://example.com/a", "name": "../up"}),
            json!({"url": "https://example.com/taken.git"}),
            json!({"url": "https://example.com/a", "scope": "project"}),
            json!({"path": "missing"}),
        ] {
            assert!(Request::read(root, None, &args).is_err(), "{args}");
        }
        assert!(!root.join("staging").exists());
    }
}
