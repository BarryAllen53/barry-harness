use std::collections::HashMap;

use leptos::{prelude::*, task::spawn_local};

use crate::{
    components::conversation::{now_secs, offset_minutes},
    ipc,
    logic::{
        background::Mark,
        clock::ago_label,
        prefs::{SessionSort, view},
        session_rows::{Row, arrange, matches},
        session_title::title_for,
    },
    router::{Route, navigate},
};

const MIN_SEARCH_CHARS: usize = 2;

pub fn set_flag(id: String, flag: &'static str, on: bool, refresh: Callback<()>) {
    spawn_local(async move {
        match ipc::session_flag_set(&id, flag, on).await {
            Ok(_) => refresh.run(()),
            Err(error) => report_warn!("the conversation could not be changed: {}", error.message),
        }
    });
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    title: String,
    folder: String,
    tags: String,
}

impl Draft {
    fn tags(&self) -> Vec<String> {
        self.tags
            .split(',')
            .map(|tag| tag.trim().to_owned())
            .filter(|tag| !tag.is_empty())
            .collect()
    }
}

fn save(id: String, draft: Draft, refresh: Callback<()>, editing: RwSignal<bool>) {
    spawn_local(async move {
        let labels = ipc::session_labels_set(&id, Some(&draft.folder), &draft.tags()).await;
        let saved = match labels {
            Ok(_) => ipc::session_rename(&id, &draft.title).await,
            Err(error) => Err(error),
        };
        match saved {
            Ok(_) => {
                refresh.run(());
                editing.set(false);
            }
            Err(error) => {
                report_warn!("session could not be renamed: {}", error.message);
            }
        }
    });
}

#[component]
fn SessionRow(
    id: String,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    refresh: Callback<()>,
    route: RwSignal<Route>,
    hits: RwSignal<Vec<ipc::SearchHit>>,
    clock: RwSignal<i64>,
    marks: Memo<HashMap<String, Mark>>,
    on_deleted: Callback<(String, String)>,
) -> impl IntoView {
    let id = StoredValue::new(id);
    let summary = Memo::new(move |_| {
        sessions.with(|list| {
            list.iter()
                .find(|session| session.id == id.get_value())
                .cloned()
        })
    });
    let pinned = Memo::new(move |_| {
        summary.with(|summary| summary.as_ref().is_some_and(|summary| summary.pinned))
    });
    let archived = Memo::new(move |_| {
        summary.with(|summary| summary.as_ref().is_some_and(|summary| summary.archived))
    });
    let ago = move || {
        summary.with(|summary| {
            summary
                .as_ref()
                .map(|summary| ago_label(clock.get(), summary.updated_at))
        })
    };
    let snippet = move || {
        hits.with(|hits| {
            hits.iter().find(|hit| hit.id == id.get_value()).map(|hit| {
                let count = if hit.matches == 1 {
                    "1 message".to_owned()
                } else {
                    format!("{} messages", hit.matches)
                };
                format!("{count}: {}", hit.snippet)
            })
        })
    };
    let mark = Memo::new(move |_| marks.with(|marks| marks.get(&id.get_value()).copied()));
    let title = Memo::new(move |_| {
        sessions
            .with(|list| title_for(list, &id.get_value()))
            .unwrap_or_default()
    });
    let editing = RwSignal::new(false);
    let draft = RwSignal::new(Draft::default());
    let tags = move || {
        summary
            .with(|summary| summary.as_ref().map(|summary| summary.tags.clone()))
            .filter(|tags| !tags.is_empty())
            .map(|tags| format!("#{}", tags.join(" #")))
    };
    let save_draft = move || save(id.get_value(), draft.get_untracked(), refresh, editing);
    let field = move |label: &'static str,
                      hint: &'static str,
                      list: Option<&'static str>,
                      read: fn(&Draft) -> &String,
                      write: fn(&mut Draft) -> &mut String| {
        view! {
            <input
                class="input"
                type="text"
                aria-label=label
                placeholder=hint
                list=list
                prop:value=move || draft.with(|draft| read(draft).clone())
                on:input=move |event| draft.update(|draft| *write(draft) = event_target_value(&event))
                on:keydown=move |event| {
                    match event.key().as_str() {
                        "Enter" => save_draft(),
                        "Escape" => editing.set(false),
                        _ => {}
                    }
                }
            />
        }
    };
    view! {
        <li class="session-item">
            <Show
                when=move || editing.get()
                fallback=move || view! {
                    <button
                        type="button"
                        class="session-row"
                        class:active=move || matches!(route.get(), Route::Conversation(ref current) if *current == id.get_value())
                        on:click=move |_| navigate(route, Route::Conversation(id.get_value()))
                    >
                        <span class="session-title">{move || title.get()}</span>
                        {move || mark.get().map(|mark| view! { <span class=mark.class()>{mark.label()}</span> })}
                        <span class="session-ago">{ago}</span>
                        {move || tags().map(|tags| view! { <span class="session-snippet session-tags">{tags}</span> })}
                        {move || snippet().map(|snippet| view! { <span class="session-snippet">{snippet}</span> })}
                    </button>
                    <span class="session-actions">
                    <button
                        type="button"
                        class="session-rename-open"
                        aria-label=move || if pinned.get() { format!("Unpin session {}", title.get()) } else { format!("Pin session {}", title.get()) }
                        on:click=move |_| set_flag(id.get_value(), "pinned", !pinned.get_untracked(), refresh)
                    >
                        {move || if pinned.get() { "Unpin" } else { "Pin" }}
                    </button>
                    <button
                        type="button"
                        class="session-rename-open"
                        aria-label=move || if archived.get() { format!("Take session {} out of the archive", title.get()) } else { format!("Archive session {}", title.get()) }
                        on:click=move |_| set_flag(id.get_value(), "archived", !archived.get_untracked(), refresh)
                    >
                        {move || if archived.get() { "Unarchive" } else { "Archive" }}
                    </button>
                    <button
                        type="button"
                        class="session-rename-open"
                        aria-label=move || format!("Edit the name, folder and tags of session {}", title.get())
                        on:click=move |_| {
                            draft.set(summary.with_untracked(|summary| Draft {
                                title: title.get_untracked(),
                                folder: summary
                                    .as_ref()
                                    .and_then(|summary| summary.folder.clone())
                                    .unwrap_or_default(),
                                tags: summary
                                    .as_ref()
                                    .map_or_default(|summary| summary.tags.join(", ")),
                            }));
                            editing.set(true);
                        }
                    >
                        "Edit"
                    </button>
                    <button
                        type="button"
                        class="session-remove"
                        aria-label=move || format!("Delete session {}", title.get())
                        on:click=move |_| {
                            let remove = id.get_value();
                            let name = title.get_untracked();
                            spawn_local(async move {
                                match ipc::session_delete(&remove).await {
                                    Ok(_) => {
                                        on_deleted.run((remove.clone(), name));
                                        refresh.run(());
                                        if matches!(route.get_untracked(), Route::Conversation(ref current) if *current == remove) {
                                            navigate(route, Route::Root);
                                        }
                                    }
                                    Err(error) => {
                                        report_warn!(
                                            "session could not be deleted: {}",
                                            error.message
                                        );
                                    }
                                }
                            });
                        }
                    >
                        "x"
                    </button>
                    </span>
                }
            >
                <div class="session-rename">
                    {field("Session name", "Name", None, |draft| &draft.title, |draft| &mut draft.title)}
                    {field("Folder", "Folder", Some("session-folders"), |draft| &draft.folder, |draft| &mut draft.folder)}
                    {field("Tags", "Tags, separated by commas", None, |draft| &draft.tags, |draft| &mut draft.tags)}
                    <button
                        type="button"
                        class="button"
                        on:click=move |_| save_draft()
                    >
                        "Save"
                    </button>
                    <button
                        type="button"
                        class="button button-quiet"
                        on:click=move |_| editing.set(false)
                    >
                        "Cancel"
                    </button>
                </div>
            </Show>
        </li>
    }
}

fn refresh_deleted(
    deleted: RwSignal<Vec<ipc::SessionSummary>>,
    session_error: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match ipc::session_deleted_list().await {
            Ok(list) => {
                deleted.set(list);
                session_error.set(None);
            }
            Err(error) => session_error.set(Some(error.message)),
        }
    });
}

fn restore_session(
    id: String,
    refresh: Callback<()>,
    deleted: RwSignal<Vec<ipc::SessionSummary>>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match ipc::session_restore(&id).await {
            Ok(_) => {
                refresh.run(());
                deleted.update(|entries| entries.retain(|entry| entry.id != id));
                session_error.set(None);
                navigate(route, Route::Conversation(id));
            }
            Err(error) => session_error.set(Some(error.message)),
        }
    });
}

#[component]
fn DeletedSessions(
    deleted: RwSignal<Vec<ipc::SessionSummary>>,
    show_deleted: RwSignal<bool>,
    refresh: Callback<()>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    view! {
        <Show when=move || show_deleted.get()>
            <div class="session-trash">
                <p>"Deleted sessions are kept for 30 days."</p>
                <button type="button" class="button button-quiet" on:click=move |_| refresh_deleted(deleted, session_error)>"Refresh"</button>
                <Show when=move || !deleted.get().is_empty() fallback=|| view! { <p>"No deleted sessions."</p> }>
                    <ul>
                        <For each=move || deleted.get() key=|item| item.id.clone() let:item>
                            {let id = item.id.clone();let purge_id=id.clone(); view! {
                                <li>
                                    <span>{item.title}</span>
                                    <button type="button" class="button" on:click=move |_| {
                                        if !busy.get_untracked(){restore_session(id.clone(), refresh, deleted, route, session_error);}
                                    } disabled=move || busy.get()>"Restore"</button>
                                    <button type="button" class="button trash-delete" disabled=move || busy.get() on:click=move |_|{
                                        if busy.get_untracked(){return;}
                                        busy.set(true);
                                        let id=purge_id.clone();
                                        spawn_local(async move{
                                            let result=ipc::session_purge(&id).await;
                                            if busy.try_get_untracked().is_none(){return;}
                                            busy.set(false);
                                            match result{
                                                Ok(true)=>{deleted.update(|items|items.retain(|entry|entry.id!=id));session_error.set(None);},
                                                Ok(false)=>{},
                                                Err(error)=>{session_error.set(Some(error.message));}
                                            }
                                        });
                                    }>"Delete"</button>
                                </li>
                            }}
                        </For>
                    </ul>
                </Show>
            </div>
        </Show>
    }
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn SessionRail(
    marks: Memo<HashMap<String, Mark>>,
    on_close: Callback<()>,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    refresh: Callback<()>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
    project: Signal<Option<String>>,
) -> impl IntoView {
    let deleted = RwSignal::new(Vec::<ipc::SessionSummary>::new());
    let show_deleted = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let hits = RwSignal::new(Vec::<ipc::SearchHit>::new());
    let search = StoredValue::new(0_u64);
    let show_archived = RwSignal::new(false);
    let undo = RwSignal::new(None::<(String, String)>);
    let prefs = view();
    let clock = RwSignal::new(now_secs());
    let ticking = set_interval_with_handle(
        move || clock.set(now_secs()),
        std::time::Duration::from_mins(1),
    )
    .ok();
    on_cleanup(move || {
        if let Some(ticking) = ticking {
            ticking.clear();
        }
    });
    Effect::new(move |_| {
        let needle = query.get().trim().to_owned();
        search.update_value(|search| *search += 1);
        let request = search.get_value();
        if needle.chars().count() < MIN_SEARCH_CHARS {
            hits.set(Vec::new());
            return;
        }
        set_timeout(
            move || {
                if search.try_get_value() != Some(request) {
                    return;
                }
                spawn_local(async move {
                    let found = ipc::session_search(&needle).await.unwrap_or_default();
                    if search.try_get_value() == Some(request) {
                        hits.set(found);
                    }
                });
            },
            std::time::Duration::from_millis(250),
        );
    });
    let filtered = Memo::new(move |_| {
        let needle = query.get().trim().to_lowercase();
        let project = project.get();
        let archived = show_archived.get();
        let mut list = sessions.get();
        hits.with(|hits| {
            list.retain(|session| {
                session.project == project
                    && session.archived == archived
                    && (needle.is_empty()
                        || matches(session, &needle)
                        || hits.iter().any(|hit| hit.id == session.id))
            });
        });
        let sort = prefs.with(|prefs| prefs.sort);
        arrange(list, sort, clock.get().max(now_secs()), offset_minutes())
    });
    let folders = Memo::new(move |_| {
        sessions.with(|list| {
            list.iter()
                .filter_map(|session| session.folder.clone())
                .collect::<std::collections::BTreeSet<_>>()
        })
    });
    let on_deleted = Callback::new(move |deleted: (String, String)| {
        undo.set(Some(deleted.clone()));
        set_timeout(
            move || {
                if undo.try_with_untracked(|shown| shown.as_ref() == Some(&deleted)) == Some(true) {
                    undo.set(None);
                }
            },
            std::time::Duration::from_secs(12),
        );
    });
    let new_session = move |_| {
        spawn_local(async move {
            match ipc::session_new(None).await {
                Ok(view) => {
                    navigate(route, Route::Conversation(view.id));
                    refresh.run(());
                }
                Err(error) => {
                    session_error.set(Some(error.message.clone()));
                    report_warn!("session could not be created: {}", error.message);
                }
            }
        });
    };
    view! {
        <aside class="session-rail" aria-label="Sessions">
            <button type="button" class="button mobile-rail-close" on:click=move |_| on_close.run(())>"Close sessions"</button>
            <button
                type="button"
                class="button rail-new"
                aria-keyshortcuts="Control+N"
                title="New session (Ctrl+N)"
                on:click=new_session
            >
                "New session"
            </button>
            <input
                class="input session-search"
                type="search"
                placeholder="Search sessions, or #tag"
                aria-label="Search sessions"
                prop:value=move || query.get()
                on:input=move |event| query.set(event_target_value(&event))
            />
            <datalist id="session-folders">
                {move || folders.get().into_iter().map(|folder| view! { <option value=folder></option> }).collect_view()}
            </datalist>
            <div class="session-tools">
                <select
                    aria-label="Sort sessions"
                    on:change=move |event| {
                        let sort = SessionSort::from_value(&event_target_value(&event));
                        prefs.update(|prefs| prefs.sort = sort);
                    }
                >
                    <option value="recent" selected=move || prefs.with(|prefs| prefs.sort == SessionSort::Recent)>"Last used"</option>
                    <option value="created" selected=move || prefs.with(|prefs| prefs.sort == SessionSort::Created)>"Newest"</option>
                    <option value="name" selected=move || prefs.with(|prefs| prefs.sort == SessionSort::Name)>"Name"</option>
                    <option value="folder" selected=move || prefs.with(|prefs| prefs.sort == SessionSort::Folder)>"Folder"</option>
                </select>
                <button
                    type="button"
                    class="button button-quiet"
                    aria-pressed=move || show_archived.get().to_string()
                    on:click=move |_| show_archived.update(|show| *show = !*show)
                >
                    "Archive"
                </button>
            </div>
            {move || undo.get().map(|(id, title)| view! {
                <p class="session-undo" role="status">
                    <span>{format!("Deleted \"{title}\"")}</span>
                    <button type="button" class="button button-quiet" on:click=move |_| {
                        undo.set(None);
                        restore_session(id.clone(), refresh, deleted, route, session_error);
                    }>"Undo"</button>
                </p>
            })}
            {move || (filtered.get().is_empty() && !query.get().trim().is_empty()).then(|| view! {
                <p class="session-empty">"No sessions match."</p>
            })}
            {move || (filtered.get().is_empty() && query.get().trim().is_empty()).then(|| view! {
                <p class="session-empty">{if show_archived.get() { "No archived sessions in this project." } else { "No sessions in this project." }}</p>
            })}
            {move || session_error.get().map(|message| view! {
                <p class="session-error" role="alert">{message}</p>
            })}
            <ul class="session-list">
                <For each=move || filtered.get() key=Row::clone let:row>
                    {match row {
                        Row::Heading(label) => view! { <li class="session-group">{label}</li> }.into_any(),
                        Row::Session(id) => view! {
                            <SessionRow id=id sessions=sessions refresh=refresh route=route hits=hits clock=clock marks=marks on_deleted=on_deleted />
                        }.into_any(),
                    }}
                </For>
            </ul>
            <button type="button" class="button button-quiet" aria-expanded=move || show_deleted.get().to_string()
                on:click=move |_| {
                    let open = !show_deleted.get_untracked();
                    show_deleted.set(open);
                    if open { refresh_deleted(deleted, session_error); }
                }>
                "Deleted sessions"
            </button>
            <DeletedSessions deleted=deleted show_deleted=show_deleted refresh=refresh route=route session_error=session_error />
        </aside>
    }
}
