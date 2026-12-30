use std::collections::HashSet;

use leptos::{prelude::*, task::spawn_local};

use crate::ipc::{self, PublishRequest, WorkspaceFile, WorkspaceOverview};

#[derive(Clone, Copy)]
pub struct Publishing {
    pub session: RwSignal<Option<String>>,
    pub overview: RwSignal<Option<WorkspaceOverview>>,
    pub selected: RwSignal<Option<String>>,
    pub generating: Signal<bool>,
    pub left_out: RwSignal<HashSet<String>>,
    message: RwSignal<String>,
    branch: RwSignal<String>,
    title: RwSignal<String>,
    body: RwSignal<String>,
    draft: RwSignal<bool>,
    busy: RwSignal<bool>,
    note: RwSignal<Option<String>>,
    problem: RwSignal<Option<String>>,
    link: RwSignal<Option<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Commit,
    Sync,
    Pull,
}

impl Publishing {
    pub fn new(
        session: RwSignal<Option<String>>,
        overview: RwSignal<Option<WorkspaceOverview>>,
        selected: RwSignal<Option<String>>,
        generating: Signal<bool>,
    ) -> Self {
        Self {
            session,
            overview,
            selected,
            generating,
            left_out: RwSignal::new(HashSet::new()),
            message: RwSignal::new(String::new()),
            branch: RwSignal::new(String::new()),
            title: RwSignal::new(String::new()),
            body: RwSignal::new(String::new()),
            draft: RwSignal::new(false),
            busy: RwSignal::new(false),
            note: RwSignal::new(None),
            problem: RwSignal::new(None),
            link: RwSignal::new(None),
        }
    }

    pub fn clear(self) {
        self.left_out.set(HashSet::new());
        for text in [self.message, self.branch, self.title, self.body] {
            text.set(String::new());
        }
        self.draft.set(false);
        self.note.set(None);
        self.problem.set(None);
        self.link.set(None);
    }

    fn blocked(self) -> bool {
        self.busy.get() || self.generating.get()
    }

    fn send(self, request: PublishRequest, step: Step) {
        let Some(id) = self.session.get_untracked() else {
            return;
        };
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        self.note.set(None);
        self.problem.set(None);
        self.link.set(None);
        spawn_local(async move {
            let answer = ipc::workspace_publish(&id, &request).await;
            if self.busy.try_get_untracked().is_none() {
                return;
            }
            self.busy.set(false);
            if self.session.get_untracked().as_deref() != Some(&id) {
                return;
            }
            match answer {
                Ok(done) => {
                    match step {
                        Step::Commit => {
                            self.message.set(String::new());
                            self.branch.set(String::new());
                            self.left_out.set(HashSet::new());
                            self.selected.set(None);
                        }
                        Step::Pull => {
                            self.title.set(String::new());
                            self.body.set(String::new());
                        }
                        Step::Sync => {}
                    }
                    self.overview.set(Some(done.overview));
                    self.note.set(Some(done.note));
                    self.link.set(done.link);
                }
                Err(error) => self.problem.set(Some(error.message)),
            }
        });
    }
}

fn picked(files: &[WorkspaceFile], left_out: &HashSet<String>) -> Vec<String> {
    files
        .iter()
        .filter(|file| file.status != "conflict" && !left_out.contains(&file.path))
        .map(|file| file.path.clone())
        .collect()
}

fn named_branch(data: &WorkspaceOverview) -> Option<String> {
    data.branch
        .clone()
        .filter(|branch| branch != "Detached HEAD")
}

fn push_label(data: &WorkspaceOverview) -> Option<String> {
    let branch = named_branch(data)?;
    if data.remotes.is_empty() || data.commits.is_empty() {
        return None;
    }
    match (data.upstream.is_some(), data.ahead) {
        (false, _) => Some(format!("Publish {branch}")),
        (true, Some(1)) => Some("Push 1 commit".to_owned()),
        (true, Some(ahead)) if ahead > 1 => Some(format!("Push {ahead} commits")),
        _ => None,
    }
}

fn pull_label(data: &WorkspaceOverview) -> Option<String> {
    match (data.upstream.is_some(), data.behind) {
        (true, Some(1)) => Some("Pull 1 commit".to_owned()),
        (true, Some(behind)) if behind > 1 => Some(format!("Pull {behind} commits")),
        _ => None,
    }
}

fn outcome(publishing: Publishing) -> impl IntoView {
    view! {
        <div role="status">
            {move || publishing.busy.get().then(|| view! { <p class="workspace-muted">"Working…"</p> })}
            {move || publishing.note.get().map(|note| view! { <p class="workspace-muted">{note}</p> })}
            {move || publishing.link.get().map(|url| view! {
                <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">"Open the pull request"</a>
            })}
        </div>
        {move || publishing.problem.get().map(|problem| view! { <p class="workspace-message workspace-problem" role="alert">{problem}</p> })}
    }
}

fn sync_buttons(data: &WorkspaceOverview, publishing: Publishing) -> impl IntoView {
    let push = push_label(data);
    let pull = pull_label(data);
    view! {
        {pull.map(|label| view! {
            <button type="button" class="button button-quiet" disabled=move || publishing.blocked()
                on:click=move |_| publishing.send(PublishRequest::Pull, Step::Sync)>{label}</button>
        })}
        {push.map(|label| view! {
            <button type="button" class="button button-quiet" disabled=move || publishing.blocked()
                on:click=move |_| publishing.send(PublishRequest::Push, Step::Sync)>{label}</button>
        })}
    }
}

pub fn commit_form(data: &WorkspaceOverview, publishing: Publishing) -> AnyView {
    let files = StoredValue::new(data.files.clone());
    let chosen = move || {
        files.with_value(|files| publishing.left_out.with(|left_out| picked(files, left_out)))
    };
    let commit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        let branch = publishing.branch.get_untracked().trim().to_owned();
        publishing.send(
            PublishRequest::Commit {
                message: publishing.message.get_untracked(),
                paths: chosen(),
                branch: (!branch.is_empty()).then_some(branch),
            },
            Step::Commit,
        );
    };
    let target = named_branch(data).unwrap_or_else(|| "no branch".to_owned());
    let has_files = !data.files.is_empty();
    view! {
        <form class="workspace-publish" aria-label="Commit" on:submit=commit>
            {has_files.then(|| view! {
                <label class="field">
                    <span>"Commit message"</span>
                    <textarea rows="3" placeholder="Say what changed" prop:value=move || publishing.message.get()
                        on:input=move |event| publishing.message.set(event_target_value(&event))></textarea>
                </label>
                <label class="field">
                    <span>"New branch (optional)"</span>
                    <input type="text" placeholder=format!("Leave empty to commit to {target}") prop:value=move || publishing.branch.get()
                        on:input=move |event| publishing.branch.set(event_target_value(&event))/>
                </label>
            })}
            <div class="workspace-actions">
                {has_files.then(|| view! {
                    <button type="submit" class="button" disabled=move || publishing.blocked() || chosen().is_empty() || publishing.message.with(|text| text.trim().is_empty())>
                        {move || match chosen().len() {
                            1 => "Commit 1 file".to_owned(),
                            count => format!("Commit {count} files"),
                        }}
                    </button>
                })}
                {sync_buttons(data, publishing)}
            </div>
            {outcome(publishing)}
        </form>
    }
    .into_any()
}

pub fn file_choice(file: &WorkspaceFile, publishing: Publishing) -> AnyView {
    let path = file.path.clone();
    let shown = path.clone();
    let conflict = file.status == "conflict";
    view! {
        <input
            type="checkbox"
            aria-label=format!("Include {path} in the commit")
            disabled=conflict
            prop:checked=move || !conflict && publishing.left_out.with(|left_out| !left_out.contains(&shown))
            on:change=move |event| {
                let include = event_target_checked(&event);
                publishing.left_out.update(|left_out| {
                    if include {
                        left_out.remove(&path);
                    } else {
                        left_out.insert(path.clone());
                    }
                });
            }
        />
    }
    .into_any()
}

pub fn pull_request_form(data: &WorkspaceOverview, publishing: Publishing) -> AnyView {
    if data.github_url.is_none() || named_branch(data).is_none() {
        return ().into_any();
    }
    let ready = data.upstream.is_some() && data.ahead == Some(0);
    let open = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        publishing.send(
            PublishRequest::PullRequest {
                title: publishing.title.get_untracked(),
                body: publishing.body.get_untracked(),
                draft: publishing.draft.get_untracked(),
            },
            Step::Pull,
        );
    };
    view! {
        <h3>"New pull request"</h3>
        <form class="workspace-publish" aria-label="New pull request" on:submit=open>
            <label class="field">
                <span>"Title"</span>
                <input type="text" prop:value=move || publishing.title.get()
                    on:input=move |event| publishing.title.set(event_target_value(&event))/>
            </label>
            <label class="field">
                <span>"Description"</span>
                <textarea rows="4" prop:value=move || publishing.body.get()
                    on:input=move |event| publishing.body.set(event_target_value(&event))></textarea>
            </label>
            <label class="field field-inline">
                <input type="checkbox" prop:checked=move || publishing.draft.get()
                    on:change=move |event| publishing.draft.set(event_target_checked(&event))/>
                <span>"Open as a draft"</span>
            </label>
            {(!ready).then(|| view! { <p class="workspace-muted">"Push the branch first, then open the pull request."</p> })}
            <div class="workspace-actions">
                {sync_buttons(data, publishing)}
                <button type="submit" class="button" disabled=move || !ready || publishing.blocked() || publishing.title.with(|text| text.trim().is_empty())>"Open pull request"</button>
            </div>
            {outcome(publishing)}
        </form>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{picked, pull_label, push_label};
    use crate::ipc::WorkspaceOverview;

    fn overview(changes: &serde_json::Value) -> WorkspaceOverview {
        let mut value = serde_json::json!({
            "project": "p", "path": "C:/p", "repository": true, "branch": "topic",
            "upstream": "origin/topic", "github": null, "githubUrl": null,
            "ahead": 0, "behind": 0, "incomplete": false, "branches": [],
            "remotes": [{ "name": "origin", "url": null }],
            "commits": [{ "hash": "a", "subject": "s", "when": "now" }],
            "files": [
                { "path": "a", "oldPath": null, "status": "modified", "staged": false, "additions": 1, "deletions": 0, "binary": false },
                { "path": "b", "oldPath": null, "status": "conflict", "staged": false, "additions": 1, "deletions": 0, "binary": false },
                { "path": "c", "oldPath": null, "status": "untracked", "staged": false, "additions": 1, "deletions": 0, "binary": false }
            ]
        });
        for (key, change) in changes.as_object().unwrap() {
            value[key] = change.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn conflicts_and_unticked_files_stay_out_of_the_commit() {
        let data = overview(&serde_json::json!({}));
        assert_eq!(picked(&data.files, &HashSet::new()), ["a", "c"]);
        assert_eq!(picked(&data.files, &HashSet::from(["a".to_owned()])), ["c"]);
    }

    #[test]
    fn push_and_pull_are_offered_only_when_there_is_something_to_send() {
        let label = |changes: serde_json::Value| push_label(&overview(&changes));
        assert_eq!(label(serde_json::json!({})), None);
        assert_eq!(
            label(serde_json::json!({ "ahead": 2 })).as_deref(),
            Some("Push 2 commits")
        );
        assert_eq!(
            label(serde_json::json!({ "upstream": null, "ahead": null })).as_deref(),
            Some("Publish topic")
        );
        assert_eq!(
            label(serde_json::json!({ "upstream": null, "remotes": [] })),
            None
        );
        assert_eq!(
            label(serde_json::json!({ "branch": "Detached HEAD", "ahead": 2 })),
            None
        );
        assert_eq!(
            pull_label(&overview(&serde_json::json!({ "behind": 1 }))).as_deref(),
            Some("Pull 1 commit")
        );
    }
}
