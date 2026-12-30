use std::time::Duration;

use leptos::{prelude::*, task::spawn_local};

use crate::{
    components::{
        commit_log::CommitLog,
        publish::{Publishing, commit_form, file_choice, pull_request_form},
    },
    ipc::{
        self, Settings, TaskState, TaskView, TodoItem, TodoStatus, WorkspaceCommit, WorkspaceDiff,
        WorkspaceFile, WorkspaceOverview,
    },
    logic::usage::measure,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Overview,
    Changes,
    History,
    Branches,
    GitHub,
    Activity,
    Session,
}

const SECTIONS: [(Section, &str); 7] = [
    (Section::Overview, "Overview"),
    (Section::Changes, "Changes"),
    (Section::History, "History"),
    (Section::Branches, "Branches"),
    (Section::GitHub, "GitHub"),
    (Section::Activity, "Activity"),
    (Section::Session, "Session"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Staged,
    Unstaged,
    New,
    Modified,
    Deleted,
}

const FILTERS: [Filter; 6] = [
    Filter::All,
    Filter::Staged,
    Filter::Unstaged,
    Filter::New,
    Filter::Modified,
    Filter::Deleted,
];

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Staged => "Staged",
            Self::Unstaged => "Unstaged",
            Self::New => "New",
            Self::Modified => "Modified",
            Self::Deleted => "Deleted",
        }
    }

    fn matches(self, file: &WorkspaceFile) -> bool {
        match self {
            Self::All => true,
            Self::Staged => file.staged,
            Self::Unstaged => !file.staged,
            Self::New => matches!(file.status.as_str(), "untracked" | "added"),
            Self::Modified => matches!(file.status.as_str(), "modified" | "renamed"),
            Self::Deleted => file.status == "deleted",
        }
    }
}

struct Summary {
    changed: usize,
    new: usize,
    modified: usize,
    deleted: usize,
    staged: usize,
    added: u64,
    removed: u64,
    unknown: bool,
}

impl Summary {
    fn of(data: &WorkspaceOverview) -> Self {
        let mut summary = Self {
            changed: data.files.len(),
            new: 0,
            modified: 0,
            deleted: 0,
            staged: 0,
            added: 0,
            removed: 0,
            unknown: false,
        };
        for file in &data.files {
            if file.staged {
                summary.staged += 1;
            }
            if matches!(file.status.as_str(), "untracked" | "added") {
                summary.new += 1;
            }
            if matches!(file.status.as_str(), "modified" | "renamed") {
                summary.modified += 1;
            }
            if file.status == "deleted" {
                summary.deleted += 1;
            }
            match (file.additions, file.deletions) {
                (Some(add), Some(del)) => {
                    summary.added = summary.added.saturating_add(add);
                    summary.removed = summary.removed.saturating_add(del);
                }
                _ => summary.unknown = true,
            }
        }
        summary
    }

    fn count(&self, filter: Filter) -> usize {
        match filter {
            Filter::All => self.changed,
            Filter::Staged => self.staged,
            Filter::Unstaged => self.changed.saturating_sub(self.staged),
            Filter::New => self.new,
            Filter::Modified => self.modified,
            Filter::Deleted => self.deleted,
        }
    }
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn WorkspacePanel(
    session: RwSignal<Option<String>>,
    project: RwSignal<Option<String>>,
    generating: Signal<bool>,
    open: RwSignal<bool>,
    settings: RwSignal<Option<Settings>>,
    tasks: RwSignal<Vec<TaskView>>,
    todos: RwSignal<Vec<TodoItem>>,
    usage: RwSignal<Option<bh_types::ipc::RequestUsage>>,
    summary: Signal<Option<ipc::SessionSummary>>,
) -> impl IntoView {
    let section = RwSignal::new(Section::Overview);
    let filter = RwSignal::new(Filter::All);
    let overview = RwSignal::new(None::<WorkspaceOverview>);
    let error = RwSignal::new(None::<String>);
    let loading = RwSignal::new(false);
    let selected = RwSignal::new(None::<String>);
    let diff = RwSignal::new(None::<WorkspaceDiff>);
    let diff_error = RwSignal::new(None::<String>);
    let expanded_diff = RwSignal::new(false);
    let log = CommitLog::new(session);
    let publishing = Publishing::new(session, overview, selected, generating);
    let revision = StoredValue::new(0_u64);
    let diff_revision = StoredValue::new(0_u64);
    let current_project = StoredValue::new((None::<String>, None::<String>));
    let panel = NodeRef::<leptos::html::Aside>::new();
    let panel_focused = move || {
        use wasm_bindgen::JsCast;
        let Some(active) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.active_element())
        else {
            return false;
        };
        let Some(root) = panel.get_untracked() else {
            return false;
        };
        let root: &web_sys::Node = root.unchecked_ref();
        root.contains(Some(active.unchecked_ref()))
    };
    let refresh = move || {
        revision.update_value(|value| *value = value.wrapping_add(1));
        let current = revision.get_value();
        let Some(id) = session.get_untracked() else {
            overview.set(None);
            loading.set(false);
            return;
        };
        loading.set(true);
        spawn_local(async move {
            let response = ipc::workspace_overview(&id).await;
            if revision.try_get_value() != Some(current)
                || session.get_untracked().as_deref() != Some(&id)
            {
                return;
            }
            loading.set(false);
            match response {
                Ok(value) => {
                    overview.set(Some(value));
                    error.set(None);
                }
                Err(problem) => {
                    overview.set(None);
                    error.set(Some(problem.message));
                }
            }
        });
    };
    Effect::new(move || {
        let key = (session.get(), project.get());
        let _ = generating.get();
        if current_project.get_value() != key {
            current_project.set_value(key);
            overview.set(None);
            error.set(None);
            publishing.clear();
            log.clear();
            filter.set(Filter::All);
            section.set(Section::Overview);
        }
        if open.get() {
            refresh();
        }
    });
    let timer = set_interval_with_handle(
        move || {
            if open.get_untracked()
                && generating.get_untracked()
                && !loading.get_untracked()
                && !panel_focused()
            {
                refresh();
            }
        },
        Duration::from_secs(10),
    )
    .ok();
    on_cleanup(move || {
        if let Some(timer) = timer {
            timer.clear();
        }
    });
    Effect::new(move || {
        let _ = (session.get(), project.get());
        diff_revision.update_value(|value| *value = value.wrapping_add(1));
        selected.set(None);
        diff.set(None);
        diff_error.set(None);
        expanded_diff.set(false);
    });
    Effect::new(move || {
        let _ = overview.with(|data| {
            data.as_ref()
                .map(|data| data.commits.first().map(|commit| commit.hash.clone()))
        });
        if section.get() == Section::History && open.get() {
            log.load(false);
        }
    });
    let last_diff = StoredValue::new(None::<String>);
    Effect::new(move || {
        let path = selected.get();
        let _ = overview.get();
        diff_revision.update_value(|value| *value = value.wrapping_add(1));
        let current = diff_revision.get_value();
        if last_diff.get_value() != path {
            diff.set(None);
            diff_error.set(None);
            last_diff.set_value(path.clone());
        }
        let Some(path) = path else { return };
        let Some(id) = session.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let response = ipc::workspace_diff(&id, &path).await;
            if diff_revision.try_get_value() != Some(current)
                || session.get_untracked().as_deref() != Some(&id)
            {
                return;
            }
            match response {
                Ok(value) => {
                    diff.set(Some(value));
                    diff_error.set(None);
                }
                Err(problem) => diff_error.set(Some(problem.message)),
            }
        });
    });
    let open_file = move |path: String| {
        section.set(Section::Changes);
        selected.set(Some(path));
    };
    let tasks_signal: Signal<Vec<TaskView>> = tasks.into();
    let todos_signal: Signal<Vec<TodoItem>> = todos.into();
    let usage_signal: Signal<Option<bh_types::ipc::RequestUsage>> = usage.into();
    let session_signal: Signal<Option<String>> = session.into();
    let settings_signal: Signal<Option<Settings>> = settings.into();
    let path_signal = Signal::derive(move || {
        overview.with(|data| data.as_ref().and_then(|data| data.path.clone()))
    });
    view! {
        <Show when=move || open.get()>
            <aside class="workspace-panel" aria-label="Project workspace" node_ref=panel>
                <header class="workspace-header">
                    <div class="workspace-heading">
                        <span class="workspace-eyebrow">"WORKSPACE"</span>
                        <div class="workspace-title">
                            <h2>{move || overview.with(|data| data.as_ref().and_then(|data| data.project.clone()).unwrap_or_else(|| "Project".to_owned()))}</h2>
                            {move || {
                                overview.with(|data| data.as_ref().and_then(|data| data.branch.clone()))
                                    .filter(|branch| branch != "Detached HEAD")
                                    .map(|branch| view! { <span class="workspace-branch-chip">{branch}</span> })
                            }}
                        </div>
                    </div>
                    <div class="workspace-actions">
                        <button type="button" class="button button-quiet" aria-label="Refresh project" disabled=move || loading.get() on:click=move |_| refresh()>"Refresh"</button>
                        <button type="button" class="button button-quiet" aria-label="Close project panel" on:click=move |_| open.set(false)>"Close"</button>
                    </div>
                </header>
                <nav class="workspace-tabs" aria-label="Project sections">
                    {SECTIONS
                        .into_iter()
                        .map(|(value, label)| {
                            view! {
                                <button
                                    type="button"
                                    class:active=move || section.get() == value
                                    aria-pressed=move || (section.get() == value).to_string()
                                    on:click=move |_| section.set(value)
                                >
                                    {label}
                                </button>
                            }
                        })
                        .collect_view()}
                </nav>
                <div class="workspace-content">
                    {move || error.get().map(|message| view! { <p class="workspace-message" role="alert">{message}</p> })}
                    {move || {
                        let current = section.get();
                        if current == Section::Activity {
                            return activity_section(
                                tasks_signal,
                                todos_signal,
                                usage_signal,
                                summary,
                            );
                        }
                        if current == Section::Session {
                            return session_section(
                                settings_signal,
                                path_signal,
                                usage_signal,
                                session_signal,
                                summary,
                            );
                        }
                        overview.with(|data| match data {
                            None if loading.get() => view! { <p class="workspace-message">"Loading project…"</p> }.into_any(),
                            None => view! { <p class="workspace-message">"Choose a project to see its changes."</p> }.into_any(),
                            Some(data) if data.project.is_none() => view! { <p class="workspace-message">"Choose a project to see its changes."</p> }.into_any(),
                            Some(data) if !data.repository => view! {
                                <div class="workspace-empty"><strong>{data.project.clone().unwrap_or_default()}</strong><p>"This folder is not a Git repository."</p></div>
                            }.into_any(),
                            Some(data) => match current {
                                Section::Overview => overview_section(data, section, selected, open_file),
                                Section::Changes => changes_section(data, filter, publishing, diff, diff_error, expanded_diff, open_file),
                                Section::History => history_section(data, log),
                                Section::Branches => branches_section(data),
                                Section::GitHub => github_section(data, publishing),
                                Section::Activity | Section::Session => view! { <p class="workspace-message">"Choose a section."</p> }.into_any(),
                            },
                        })
                    }}
                </div>
            </aside>
        </Show>
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "untracked" => "New",
        "added" => "Added",
        "deleted" => "Deleted",
        "renamed" => "Renamed",
        "conflict" => "Conflict",
        _ => "Modified",
    }
}

fn file_stats(file: &WorkspaceFile) -> String {
    if file.binary {
        return "Binary".to_owned();
    }
    match (file.additions, file.deletions) {
        (Some(add), Some(del)) => format!("+{add} −{del}"),
        _ => String::new(),
    }
}

fn summary_cards(summary: &Summary) -> AnyView {
    view! {
        <div class="workspace-summary">
            <div><strong>{summary.changed}</strong><span>"changed"</span></div>
            <div><strong>{summary.new}</strong><span>"new"</span></div>
            <div><strong class="workspace-removed">{summary.deleted}</strong><span>"deleted"</span></div>
            <div><strong class="workspace-added">{format!("+{}", summary.added)}</strong><span>"lines"</span></div>
            <div><strong class="workspace-removed">{format!("−{}", summary.removed)}</strong><span>"lines"</span></div>
        </div>
    }
    .into_any()
}

fn sync_label(data: &WorkspaceOverview) -> String {
    match (data.ahead, data.behind) {
        (Some(0), Some(0)) => "Up to date with upstream".to_owned(),
        (Some(ahead), Some(behind)) => format!("{ahead} ahead · {behind} behind"),
        _ if data.upstream.is_some() => "Tracking branch".to_owned(),
        _ => "No tracking branch".to_owned(),
    }
}

fn branch_path(branch: &str) -> String {
    branch
        .split('/')
        .map(|part| String::from(js_sys::encode_uri_component(part)))
        .collect::<Vec<_>>()
        .join("/")
}

fn compare_url(data: &WorkspaceOverview) -> Option<String> {
    let base = data.github_url.as_deref()?;
    let branch = data
        .branch
        .as_deref()
        .filter(|branch| *branch != "Detached HEAD")?;
    let upstream = data.upstream.as_deref()?;
    let target = upstream.split_once('/').map_or(upstream, |(_, name)| name);
    Some(format!(
        "{base}/compare/{}...{}",
        branch_path(target),
        branch_path(branch)
    ))
}

fn branch_url(data: &WorkspaceOverview) -> Option<String> {
    let base = data.github_url.as_deref()?;
    let branch = data
        .branch
        .as_deref()
        .filter(|branch| *branch != "Detached HEAD")?;
    Some(format!("{base}/tree/{}", branch_path(branch)))
}

fn github_link(data: &WorkspaceOverview) -> AnyView {
    match (data.github.as_ref(), data.github_url.as_ref()) {
        (Some(name), Some(url)) => view! {
            <a class="workspace-link" href=url.clone() target="_blank" rel="noopener noreferrer">{name.clone()}</a>
        }
        .into_any(),
        _ => view! { <span class="workspace-muted">"No GitHub remote"</span> }.into_any(),
    }
}

fn overview_section(
    data: &WorkspaceOverview,
    section: RwSignal<Section>,
    selected: RwSignal<Option<String>>,
    open_file: impl Fn(String) + Copy + Send + Sync + 'static,
) -> AnyView {
    let summary = Summary::of(data);
    let branch = data.branch.clone().unwrap_or_else(|| "Unknown".to_owned());
    let sync = sync_label(data);
    let last = data.commits.first().map_or_else(
        || "No commits yet".to_owned(),
        |commit| format!("{} · {}", commit.subject, commit.hash),
    );
    let top: Vec<WorkspaceFile> = data.files.iter().take(5).cloned().collect();
    let total = data.files.len();
    let compare = compare_url(data);
    view! {
        <div class="workspace-overview">
            {summary_cards(&summary)}
            <div class="workspace-cards">
                <div class="workspace-card">
                    <span class="workspace-label">"BRANCH"</span>
                    <strong>{branch}</strong>
                    <span class="workspace-muted">{sync}</span>
                </div>
                <div class="workspace-card">
                    <span class="workspace-label">"GITHUB"</span>
                    {github_link(data)}
                </div>
                <div class="workspace-card">
                    <span class="workspace-label">"LAST COMMIT"</span>
                    <strong>{last}</strong>
                </div>
            </div>
            {data.incomplete.then(|| view! { <p class="workspace-message">"Some changes could not be shown. Refresh or use Git for the complete list."</p> })}
            <h3>"Changed files"</h3>
            {top.is_empty().then(|| view! { <div class="workspace-empty"><strong>"All caught up"</strong><p>"There are no uncommitted changes."</p></div> })}
            <ul class="workspace-files" aria-label="Changed files">
                {top.iter().map(|file| file_row(file, None, selected, open_file)).collect_view()}
            </ul>
            {(total > top.len()).then(|| view! {
                <button type="button" class="button button-quiet" on:click=move |_| section.set(Section::Changes)>{format!("View all {total} changes")}</button>
            })}
            {compare.map(|url| view! { <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">"Compare with upstream"</a> })}
            <h3>"Recent commits"</h3>
            <ol class="workspace-commits">
                {data.commits.iter().take(3).map(commit_row).collect_view()}
            </ol>
        </div>
    }
    .into_any()
}

fn changes_section(
    data: &WorkspaceOverview,
    filter: RwSignal<Filter>,
    publishing: Publishing,
    diff: RwSignal<Option<WorkspaceDiff>>,
    diff_error: RwSignal<Option<String>>,
    expanded_diff: RwSignal<bool>,
    open_file: impl Fn(String) + Copy + Send + Sync + 'static,
) -> AnyView {
    let selected = publishing.selected;
    let summary = Summary::of(data);
    let files = StoredValue::new(data.files.clone());
    let details = StoredValue::new(data.files.clone());
    let unknown_counts = summary.unknown;
    let incomplete = data.incomplete;
    view! {
        <div class="workspace-changes">
            {summary_cards(&summary)}
            <p class="workspace-muted">{format!("{} staged · {} unstaged", summary.staged, summary.changed.saturating_sub(summary.staged))}</p>
            {unknown_counts.then(|| view! { <p class="workspace-message">"Line totals exclude files whose changes could not be counted."</p> })}
            {incomplete.then(|| view! { <p class="workspace-message">"Some changes could not be shown. Refresh or use Git for the complete list."</p> })}
            {commit_form(data, publishing)}
            <div class="workspace-filters" role="group" aria-label="Filter changes">
                {FILTERS
                    .into_iter()
                    .map(|choice| {
                        let count = summary.count(choice);
                        view! {
                            <button
                                type="button"
                                class="workspace-filter"
                                class:active=move || filter.get() == choice
                                disabled=count == 0
                                on:click=move |_| filter.set(choice)
                            >
                                {format!("{} {count}", choice.label())}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            {move || files.with_value(|files| {
                let active = filter.get();
                let count = files.iter().filter(|file| active.matches(file)).count();
                (count == 0).then(|| view! {
                    <div class="workspace-empty">
                        <strong>"Nothing here"</strong>
                        <p>{if files.is_empty() { "There are no uncommitted changes.".to_owned() } else { format!("No {} files.", active.label().to_lowercase()) }}</p>
                    </div>
                })
            })}
            <ul class="workspace-files" aria-label="Changed files">
                {move || files.with_value(|files| {
                    let active = filter.get();
                    files.iter().filter(|file| active.matches(file)).map(|file| file_row(file, Some(publishing), selected, open_file)).collect_view()
                })}
            </ul>
            {move || selected.get().map(|path| {
                let file = details.with_value(|files| files.iter().find(|file| file.path == path).cloned());
                let line_totals = file.as_ref().map_or_else(String::new, file_stats);
                let state = file.as_ref().map_or("Modified", |file| status_label(&file.status));
                let detail = if line_totals.is_empty() { state.to_owned() } else { format!("{state} · {line_totals}") };
                let heading = path.clone();
                view! {
                    <section class="workspace-diff" class:expanded=move || expanded_diff.get() aria-label="File changes">
                        <header>
                            <div class="workspace-diff-heading">
                                <span class="workspace-eyebrow">"FILE CHANGES"</span>
                                <h3>{heading}</h3>
                                <span class="workspace-muted">{detail}</span>
                            </div>
                            <div class="workspace-actions">
                                <button type="button" class="button button-quiet" on:click=move |_| expanded_diff.update(|value| *value = !*value)>{move || if expanded_diff.get() { "Minimize" } else { "Expand" }}</button>
                                <button type="button" class="button button-quiet" on:click=move |_| { selected.set(None); diff.set(None); expanded_diff.set(false); }>"Close"</button>
                            </div>
                        </header>
                        {move || diff_error.get().map(|message| view! { <p class="workspace-message" role="alert">{message}</p> })}
                        {move || diff.get().map_or_else(
                            || view! { <p class="workspace-message">"Loading changes…"</p> }.into_any(),
                            |content| {
                                let truncated = content.truncated;
                                let text = content.text;
                                view! {
                                    {truncated.then(|| view! { <p class="workspace-message">"This diff is large; only the beginning is shown."</p> })}
                                    {diff_view(text)}
                                }.into_any()
                            },
                        )}
                    </section>
                }
            })}
        </div>
    }
    .into_any()
}

fn history_section(data: &WorkspaceOverview, log: CommitLog) -> AnyView {
    let sync = sync_label(data);
    let upstream = data
        .upstream
        .clone()
        .unwrap_or_else(|| "No upstream configured".to_owned());
    let compare = compare_url(data);
    view! {
        <div class="workspace-history">
            <div class="workspace-card">
                <span class="workspace-label">"SYNC"</span>
                <strong>{sync}</strong>
                <span class="workspace-muted">{upstream}</span>
            </div>
            {compare.map(|url| view! { <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">"Compare with upstream"</a> })}
            {log.view()}
        </div>
    }
    .into_any()
}

fn branches_section(data: &WorkspaceOverview) -> AnyView {
    let count = data.branches.len();
    view! {
        <div class="workspace-branches">
            <p class="workspace-muted">{format!("{count} local branches")}</p>
            {data.branches.is_empty().then(|| view! { <div class="workspace-empty"><strong>"No branches"</strong><p>"This repository has no branches yet."</p></div> })}
            <ul class="workspace-branch-list">
                {data.branches.iter().map(|branch| {
                    let name = branch.name.clone();
                    let upstream = branch.upstream.clone().unwrap_or_else(|| "No upstream".to_owned());
                    let when = branch.when.clone();
                    view! {
                        <li class:current=branch.current>
                            <div class="workspace-branch-name">
                                <strong>{name}</strong>
                                {branch.current.then(|| view! { <span class="workspace-badge">"Current"</span> })}
                            </div>
                            <span class="workspace-muted">{upstream}</span>
                            {when.map(|when| view! { <span class="workspace-muted">{when}</span> })}
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
    .into_any()
}

fn github_section(data: &WorkspaceOverview, publishing: Publishing) -> AnyView {
    let branch = data.branch.clone().unwrap_or_else(|| "Unknown".to_owned());
    let upstream = data
        .upstream
        .clone()
        .unwrap_or_else(|| "Not set".to_owned());
    let branch_url = branch_url(data);
    let compare = compare_url(data);
    let pulls = data.github_url.as_ref().map(|base| format!("{base}/pulls"));
    view! {
        <div class="workspace-github">
            <div class="workspace-card">
                <span class="workspace-label">"REPOSITORY"</span>
                {github_link(data)}
            </div>
            <dl class="workspace-facts">
                <div><dt>"Branch"</dt><dd>{branch}</dd></div>
                <div><dt>"Upstream"</dt><dd>{upstream}</dd></div>
            </dl>
            <div class="workspace-links">
                {branch_url.map(|url| view! { <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">"Open branch"</a> })}
                {compare.map(|url| view! { <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">"Compare changes"</a> })}
                {pulls.map(|url| view! { <a class="workspace-link" href=url target="_blank" rel="noopener noreferrer">"Pull requests"</a> })}
            </div>
            {pull_request_form(data, publishing)}
            <h3>"Remotes"</h3>
            {data.remotes.is_empty().then(|| view! { <p class="workspace-muted">"No remotes configured."</p> })}
            <ul class="workspace-remotes">
                {data.remotes.iter().map(|remote| view! {
                    <li><strong>{remote.name.clone()}</strong><span class="workspace-muted">{remote.url.clone().unwrap_or_default()}</span></li>
                }).collect_view()}
            </ul>
        </div>
    }
    .into_any()
}

fn permission_label(mode: &str) -> String {
    match mode {
        "allow" => "Full Access".to_owned(),
        "custom" => "Custom".to_owned(),
        "deny" => "No Tools".to_owned(),
        _ => "Default".to_owned(),
    }
}

fn session_section(
    settings: Signal<Option<Settings>>,
    path: Signal<Option<String>>,
    usage: Signal<Option<bh_types::ipc::RequestUsage>>,
    session: Signal<Option<String>>,
    summary: Signal<Option<ipc::SessionSummary>>,
) -> AnyView {
    let meter = Memo::new(move |_| measure(usage.get()));
    let value = move |pick: fn(&Settings) -> String| {
        settings
            .get()
            .map_or_else(|| "—".to_owned(), |settings| pick(&settings))
    };
    view! {
        <div class="workspace-session">
            <dl class="workspace-facts">
                <div>
                    <dt>"Project"</dt>
                    <dd>
                        {move || {
                            path.get()
                                .unwrap_or_else(|| "No project selected".to_owned())
                        }}
                    </dd>
                </div>
                <div>
                    <dt>"Conversation"</dt>
                    <dd>
                        {move || {
                            session.get().unwrap_or_else(|| "New conversation".to_owned())
                        }}
                    </dd>
                </div>
                <div><dt>"Provider"</dt><dd>{move || value(provider_label)}</dd></div>
                <div><dt>"Model"</dt><dd>{move || value(|s| s.model.clone())}</dd></div>
                <div><dt>"Effort"</dt><dd>{move || value(|s| s.effort.clone())}</dd></div>
                <div>
                    <dt>"Permissions"</dt>
                    <dd>{move || value(|s| permission_label(&s.permission_mode))}</dd>
                </div>
                <div><dt>"Shell"</dt><dd>{move || value(|s| s.shell.clone())}</dd></div>
                <div>
                    <dt>"Auto deps"</dt>
                    <dd>
                        {move || {
                            settings
                                .get()
                                .map_or_else(|| "—".to_owned(), |settings| {
                                    if settings.auto_update { "On" } else { "Off" }.to_owned()
                                })
                        }}
                    </dd>
                </div>
            </dl>
            <h3>"Context"</h3>
            <p class="workspace-context">
                {move || {
                    meter
                        .get()
                        .map_or_else(|| "Usage appears after a response.".to_owned(), |meter| {
                            meter.tokens_label()
                        })
                }}
            </p>
            <span class="workspace-muted">
                {move || {
                    meter
                        .get()
                        .and_then(|meter| meter.percent_label())
                        .unwrap_or_default()
                }}
            </span>
            <p class="workspace-muted">
                {move || meter.get().map_or_else(String::new, |meter| meter.detail())}
            </p>
            {context_details(usage, summary)}
        </div>
    }
    .into_any()
}

fn activity_section(
    tasks: Signal<Vec<TaskView>>,
    todos: Signal<Vec<TodoItem>>,
    usage: Signal<Option<bh_types::ipc::RequestUsage>>,
    summary: Signal<Option<ipc::SessionSummary>>,
) -> AnyView {
    let meter = Memo::new(move |_| measure(usage.get()));
    let done = move || {
        todos.with(|todos| {
            todos
                .iter()
                .filter(|todo| todo.status == TodoStatus::Completed)
                .count()
        })
    };
    let total = move || todos.with(Vec::len);
    let running = move || {
        tasks.with(|tasks| {
            tasks
                .iter()
                .filter(|task| matches!(task.state, TaskState::Running))
                .count()
        })
    };
    view! {
        <div class="workspace-activity">
            <div class="workspace-summary workspace-summary-small">
                <div><strong>{move || format!("{}/{}", done(), total())}</strong><span>"tasks"</span></div>
                <div><strong>{move || running().to_string()}</strong><span>"running"</span></div>
            </div>
            <h3>"Current work"</h3>
            <Show when=move || todos.with(Vec::is_empty)>
                <p class="workspace-muted">"No tasks in this conversation yet."</p>
            </Show>
            <ul>
                <For each=move || todos.get() key=|todo| (todo.text.clone(), todo.status as u8) let:todo>
                    {let state = match todo.status { TodoStatus::Pending => "To do", TodoStatus::InProgress => "In progress", TodoStatus::Completed => "Done" }; view! { <li><span>{todo.text}</span><span class="workspace-muted">{state}</span></li> }}
                </For>
            </ul>
            <h3>"Commands"</h3>
            <Show when=move || tasks.with(Vec::is_empty)>
                <p class="workspace-muted">"No background commands."</p>
            </Show>
            <ul>
                <For each=move || tasks.get() key=|task| task.id.clone() let:task>
                    {let state = match task.state { TaskState::Running => "Running", TaskState::Exited { code: Some(0) } => "Done", TaskState::Exited { .. } => "Failed", TaskState::Stopped => "Stopped" }; view! { <li><span>{task.name}</span><span class="workspace-muted">{state}</span></li> }}
                </For>
            </ul>
            <h3>"Context"</h3>
            <p>
                {move || {
                    meter.get().map_or_else(|| "Usage appears after a response.".to_owned(), |meter| {
                        meter.tokens_label()
                    })
                }}
            </p>
            {context_details(usage, summary)}
        </div>
    }
    .into_any()
}

#[allow(clippy::too_many_lines)]
fn context_details(
    usage: Signal<Option<bh_types::ipc::RequestUsage>>,
    summary: Signal<Option<ipc::SessionSummary>>,
) -> impl IntoView {
    let tokens = move || usage.get().and_then(|request| request.usage);
    let window = move || {
        usage
            .get()
            .and_then(|request| request.context)
            .and_then(|context| context.tokens)
            .map(u64::from)
    };
    let total_tokens =
        move || tokens().map(|tokens| tokens.total_input().saturating_add(tokens.output_tokens));
    let percent = move || match (total_tokens(), window()) {
        (Some(total), Some(window)) if window > 0 => Some(total.saturating_mul(100) / window),
        _ => None,
    };
    view! {
        <dl class="workspace-facts">
            <div>
                <dt>"Messages"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| {
                                number(summary.message_count as u64)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Context limit"</dt>
                <dd>{move || window().map_or_else(|| "Unknown".to_owned(), number)}</dd>
            </div>
            <div>
                <dt>"Latest request tokens"</dt>
                <dd>{move || total_tokens().map_or_else(|| "—".to_owned(), number)}</dd>
            </div>
            <div>
                <dt>"Usage"</dt>
                <dd>
                    {move || {
                        percent()
                            .map_or_else(|| "—".to_owned(), |percent| format!("{percent}%"))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Input tokens"</dt>
                <dd>
                    {move || {
                        tokens()
                            .map_or_else(|| "—".to_owned(), |tokens| number(tokens.total_input()))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Output tokens"</dt>
                <dd>
                    {move || {
                        tokens()
                            .map_or_else(|| "—".to_owned(), |tokens| number(tokens.output_tokens))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Reasoning tokens"</dt>
                <dd>
                    {move || {
                        tokens()
                            .map_or_else(|| "—".to_owned(), |tokens| {
                                number(tokens.reasoning_tokens)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Cache tokens (read/write)"</dt>
                <dd>{move || tokens().map_or_else(|| "—".to_owned(), super::status_bar::cache_label)}</dd>
            </div>
            <div>
                <dt>"Cache hit rate"</dt>
                <dd>{move || tokens().map_or_else(|| "—".to_owned(), super::status_bar::cache_hit)}</dd>
            </div>
            {move || usage.get().and_then(|request| request.cache).map(super::status_bar::cache_report)}
            {move || usage.get().and_then(|request| request.totals).map(super::status_bar::session_totals)}
            <div>
                <dt>"User messages"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| {
                                number(summary.user_messages as u64)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Assistant messages"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| {
                                number(summary.assistant_messages as u64)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Session created"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| timestamp(summary.created_at))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Last activity"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| timestamp(summary.updated_at))
                    }}
                </dd>
            </div>
        </dl>
    }
}

fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out.chars().rev().collect()
}

fn timestamp(seconds: i64) -> String {
    if seconds <= 0 {
        return "—".to_owned();
    }
    let seconds = u32::try_from(seconds).unwrap_or(u32::MAX);
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(
        f64::from(seconds) * 1000.0,
    ));
    format!(
        "{} {}",
        date.to_date_string().as_string().unwrap_or_default(),
        date.to_time_string().as_string().unwrap_or_default()
    )
}

fn provider_label(settings: &Settings) -> String {
    for provider in &settings.custom_providers {
        if provider.get("id").and_then(serde_json::Value::as_str)
            == Some(settings.provider.as_str())
            && let Some(name) = provider
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
        {
            return name.to_owned();
        }
    }
    match settings.provider.as_str() {
        "claude_code" => "Claude".to_owned(),
        "codex" => "ChatGPT".to_owned(),
        "anthropic" => "Anthropic".to_owned(),
        "openai" => "OpenAI".to_owned(),
        "gemini" => "Google".to_owned(),
        "antigravity" => "Antigravity".to_owned(),
        other => other.to_owned(),
    }
}

fn commit_row(commit: &WorkspaceCommit) -> AnyView {
    view! {
        <li>
            <span class="workspace-commit-subject">{commit.subject.clone()}</span>
            <span class="workspace-muted">{format!("{} · {}", commit.hash, commit.when)}</span>
        </li>
    }
    .into_any()
}

pub(crate) fn diff_view(text: String) -> AnyView {
    if text.lines().take(2001).count() > 2000 {
        return view! { <pre class="workspace-diff-text" tabindex="0">{text}</pre> }.into_any();
    }
    let lines: Vec<(String, &'static str)> = text
        .split_inclusive('\n')
        .map(|line| {
            let class = if line.starts_with('+') && !line.starts_with("+++") {
                "diff-added"
            } else if line.starts_with('-') && !line.starts_with("---") {
                "diff-removed"
            } else if line.starts_with("@@") {
                "diff-hunk"
            } else {
                "diff-context"
            };
            (line.to_owned(), class)
        })
        .collect();
    view! { <pre class="workspace-diff-text" tabindex="0">{lines.into_iter().map(|(line, class)| view! { <span class=class>{line}</span> }).collect_view()}</pre> }.into_any()
}

fn file_row(
    file: &WorkspaceFile,
    choice: Option<Publishing>,
    selected: RwSignal<Option<String>>,
    open_file: impl Fn(String) + Copy + Send + Sync + 'static,
) -> AnyView {
    let path = file.path.clone();
    let click_path = path.clone();
    let display_path = file
        .old_path
        .as_ref()
        .map_or_else(|| file.path.clone(), |old| format!("{old} → {}", file.path));
    let detail = file_stats(file);
    view! { <li class="workspace-row">{choice.map(|publishing| file_choice(file, publishing))}<button type="button" class="workspace-file" class:selected=move || selected.with(|selected| selected.as_deref() == Some(&path)) on:click=move |_| open_file(click_path.clone())>
        <span class=format!("workspace-file-status {}", file.status)>{status_label(&file.status)}</span>
        <span class="workspace-file-path">{display_path}</span>
        {file.staged.then(|| view! { <span class="workspace-staged">"Staged"</span> })}
        <span class="workspace-file-count">{detail}</span>
    </button></li> }.into_any()
}
