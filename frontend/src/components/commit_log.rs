use leptos::{prelude::*, task::spawn_local};

use crate::{
    components::workspace::diff_view,
    ipc::{self, CommitDetail, LoggedCommit},
};

#[derive(Clone, Copy)]
pub struct CommitLog {
    session: RwSignal<Option<String>>,
    commits: RwSignal<Vec<LoggedCommit>>,
    more: RwSignal<bool>,
    query: RwSignal<String>,
    loading: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    chosen: RwSignal<Option<String>>,
    detail: RwSignal<Option<CommitDetail>>,
    expanded: RwSignal<bool>,
    request: StoredValue<u64>,
    opening: StoredValue<u64>,
}

impl CommitLog {
    pub fn new(session: RwSignal<Option<String>>) -> Self {
        Self {
            session,
            commits: RwSignal::new(Vec::new()),
            more: RwSignal::new(false),
            query: RwSignal::new(String::new()),
            loading: RwSignal::new(false),
            error: RwSignal::new(None),
            chosen: RwSignal::new(None),
            detail: RwSignal::new(None),
            expanded: RwSignal::new(false),
            request: StoredValue::new(0),
            opening: StoredValue::new(0),
        }
    }

    fn close(self) {
        self.opening.update_value(|value| *value += 1);
        self.chosen.set(None);
        self.detail.set(None);
        self.expanded.set(false);
    }

    pub fn clear(self) {
        self.request.update_value(|value| *value += 1);
        self.commits.set(Vec::new());
        self.more.set(false);
        self.query.set(String::new());
        self.error.set(None);
        self.loading.set(false);
        self.close();
    }

    pub fn load(self, add: bool) {
        let Some(session) = self.session.get_untracked() else {
            return;
        };
        self.request.update_value(|value| *value += 1);
        let request = self.request.get_value();
        let skip = if add {
            self.commits.with_untracked(Vec::len)
        } else {
            0
        };
        let query = self.query.get_untracked();
        self.loading.set(true);
        spawn_local(async move {
            let found = ipc::workspace_history(&session, skip, query.trim()).await;
            if self.request.try_get_value() != Some(request) {
                return;
            }
            self.loading.set(false);
            match found {
                Ok(found) => {
                    self.error.set(None);
                    self.more.set(found.more);
                    if add {
                        self.commits.update(|commits| commits.extend(found.commits));
                    } else {
                        self.commits.set(found.commits);
                    }
                }
                Err(problem) => self.error.set(Some(problem.message)),
            }
        });
    }

    fn open(self, hash: String) {
        let Some(session) = self.session.get_untracked() else {
            return;
        };
        self.close();
        let opening = self.opening.get_value();
        self.chosen.set(Some(hash.clone()));
        spawn_local(async move {
            let found = ipc::workspace_commit(&session, &hash).await;
            if self.opening.try_get_value() != Some(opening) {
                return;
            }
            match found {
                Ok(found) => {
                    self.error.set(None);
                    self.detail.set(Some(found));
                }
                Err(problem) => {
                    self.chosen.set(None);
                    self.error.set(Some(problem.message));
                }
            }
        });
    }

    fn detail_view(self) -> impl IntoView {
        move || {
            let hash = self.chosen.get()?;
            Some(match self.detail.get() {
                None => {
                    view! { <p class="workspace-message">{format!("Loading {hash}\u{2026}")}</p> }
                        .into_any()
                }
                Some(found) => commit_detail(self, found),
            })
        }
    }

    pub fn view(self) -> AnyView {
        view! {
            <h3>"Commits"</h3>
            <input
                class="input"
                type="search"
                placeholder="Search messages, or paste a commit id"
                aria-label="Search commits"
                prop:value=move || self.query.get()
                on:input=move |event| self.query.set(event_target_value(&event))
                on:change=move |_| self.load(false)
            />
            {move || self.error.get().map(|message| view! { <p class="workspace-message" role="alert">{message}</p> })}
            {self.detail_view()}
            {move || (!self.loading.get() && self.commits.with(Vec::is_empty)).then(|| view! {
                <p class="workspace-muted">{if self.query.with(|query| query.trim().is_empty()) { "No commits yet." } else { "No commits match." }}</p>
            })}
            <ol class="workspace-commits">
                <For each=move || self.commits.get() key=|commit| commit.hash.clone() let:commit>
                    {commit_row(self, commit)}
                </For>
            </ol>
            <Show when=move || self.more.get()>
                <button type="button" class="button button-quiet" disabled=move || self.loading.get() on:click=move |_| self.load(true)>
                    {move || if self.loading.get() { "Loading\u{2026}" } else { "Show older commits" }}
                </button>
            </Show>
        }
        .into_any()
    }
}

fn commit_row(log: CommitLog, commit: LoggedCommit) -> impl IntoView {
    let hash = StoredValue::new(commit.hash.clone());
    view! {
        <li>
            <button
                type="button"
                class="workspace-commit"
                aria-pressed=move || log.chosen.with(|chosen| chosen.as_ref() == Some(&hash.get_value())).to_string()
                on:click=move |_| log.open(hash.get_value())
            >
                <span class="workspace-commit-subject">{commit.subject}</span>
                <span class="workspace-muted">{format!("{} \u{b7} {} \u{b7} {}", commit.hash, commit.author, commit.when)}</span>
            </button>
        </li>
    }
}

fn commit_detail(log: CommitLog, found: CommitDetail) -> AnyView {
    let CommitDetail {
        commit,
        body,
        files,
        text,
        truncated,
    } = found;
    let count = files.len();
    view! {
        <section class="workspace-diff" class:expanded=move || log.expanded.get() aria-label="Commit">
            <header>
                <div class="workspace-diff-heading">
                    <span class="workspace-eyebrow">{commit.hash}</span>
                    <h3>{commit.subject}</h3>
                    <span class="workspace-muted">{format!("{} \u{b7} {}", commit.author, commit.when)}</span>
                </div>
                <div class="workspace-actions">
                    <button type="button" class="button button-quiet" on:click=move |_| log.expanded.update(|on| *on = !*on)>
                        {move || if log.expanded.get() { "Minimize" } else { "Expand" }}
                    </button>
                    <button type="button" class="button button-quiet" on:click=move |_| log.close()>"Close"</button>
                </div>
            </header>
            {(!body.is_empty()).then(|| view! { <p class="workspace-commit-body">{body}</p> })}
            <details class="workspace-commit-files">
                <summary>{if count == 1 { "1 file".to_owned() } else { format!("{count} files") }}</summary>
                <ul>
                    {files
                        .into_iter()
                        .map(|file| {
                            let change = match (file.additions, file.deletions) {
                                (Some(added), Some(removed)) => format!("+{added} -{removed}"),
                                _ => "binary".to_owned(),
                            };
                            view! { <li><code>{file.path}</code><span class="workspace-muted">{change}</span></li> }
                        })
                        .collect_view()}
                </ul>
            </details>
            {truncated.then(|| view! { <p class="workspace-message">"This commit is large, so only the first part is shown."</p> })}
            {if text.trim().is_empty() {
                view! { <p class="workspace-message">"This commit changes no text."</p> }.into_any()
            } else {
                diff_view(text)
            }}
        </section>
    }
    .into_any()
}
