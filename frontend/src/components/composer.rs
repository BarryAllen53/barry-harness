use bh_types::ipc::Attachment;
use leptos::{
    ev,
    html::{Input, Textarea},
    prelude::*,
    task::spawn_local,
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;

use crate::{
    components::{
        icon::{Icon, IconName},
        saved_prompts::SavedPrompts,
    },
    logic::{
        mentions::{self, Mention},
        prefs,
        queue::{QueuedMessage, move_up},
    },
};

const PASTE_LINES: usize = 200;
const PASTE_CHARS: usize = 10_000;
const PASTE_BYTES: usize = 200_000;
const PASTE_NAME: &str = "pasted-text-";

fn pasted_name(files: &[Attachment]) -> String {
    let mut number = files.len() + 1;
    loop {
        let name = format!("{PASTE_NAME}{number}.txt");
        if files.iter().all(|file| attachment_name(file) != name) {
            return name;
        }
        number += 1;
    }
}

fn long_paste(text: &str) -> bool {
    text.len() <= PASTE_BYTES
        && (text.chars().count() > PASTE_CHARS || text.lines().count() > PASTE_LINES)
}

fn size_label(text: &str) -> Option<String> {
    let words = text.split_whitespace().count();
    let tokens = text.chars().count().div_ceil(4);
    match words {
        0 => None,
        1 => Some(format!("1 word, about {tokens} tokens")),
        _ => Some(format!("{words} words, about {tokens} tokens")),
    }
}

#[test]
fn long_pastes_become_files_and_get_free_names() {
    assert!(!long_paste("short"));
    assert!(long_paste(&"line\n".repeat(201)));
    assert!(long_paste(&"a".repeat(10_001)));
    assert!(!long_paste(&"a".repeat(200_001)));
    let file = |name: &str| Attachment::Inline {
        name: name.to_owned(),
        media_type: String::new(),
        data: String::new(),
    };
    assert_eq!(pasted_name(&[]), "pasted-text-1.txt");
    assert_eq!(
        pasted_name(&[file("pasted-text-2.txt")]),
        "pasted-text-3.txt"
    );
    assert_eq!(size_label(" "), None);
    assert_eq!(
        size_label("two words").as_deref(),
        Some("2 words, about 3 tokens")
    );
}

fn matching_commands(
    text: &str,
    commands: &[crate::ipc::SlashCommand],
) -> Vec<crate::ipc::SlashCommand> {
    let Some(query) = text
        .strip_prefix('/')
        .filter(|s| !s.contains(char::is_whitespace) && !s.contains('/'))
    else {
        return Vec::new();
    };
    let query = query.to_lowercase();
    let mut matches = commands
        .iter()
        .filter(|cmd| cmd.name.to_lowercase().contains(&query))
        .cloned()
        .collect::<Vec<_>>();
    matches.sort_by_key(|cmd| {
        let name = cmd.name.to_lowercase();
        (name != query, !name.starts_with(&query))
    });
    matches
}

#[test]
fn command_menu_filters_only_the_leading_command_token() {
    let commands = crate::ipc::builtin_commands();
    assert_eq!(matching_commands("/", &commands), commands);
    for name in [
        "goal",
        "architect",
        "batch",
        "watch",
        "voice",
        "context",
        "autocompact",
        "btw",
        "fork",
    ] {
        let result = matching_commands(&format!("/{name}"), &commands);
        assert_eq!(result[0].name, name);
        assert_eq!(result.iter().filter(|cmd| cmd.name == name).count(), 1);
    }
    assert_eq!(matching_commands("/REVIEW", &commands)[0].name, "review");
    assert_eq!(matching_commands("/port", &commands)[0].name, "export");
    for text in ["hello /", "/review src", "//", "/a/b", "/unknown"] {
        assert_eq!(matching_commands(text, &commands), Vec::new());
    }
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn Composer(
    generating: Signal<bool>,
    recording: Signal<bool>,
    compact_layout: RwSignal<bool>,
    on_dictate: Callback<()>,
    loading: Signal<bool>,
    input: NodeRef<Textarea>,
    on_send: Callback<(String, Vec<Attachment>), bool>,
    on_queue: Callback<(String, Vec<Attachment>), bool>,
    on_edit_queued: Callback<u64>,
    on_remove_queued: Callback<u64>,
    queued: RwSignal<Vec<QueuedMessage>>,
    on_stop: Callback<()>,
    draft: RwSignal<String>,
    files: RwSignal<Vec<Attachment>>,
    commands: RwSignal<Vec<crate::ipc::SlashCommand>>,
    session: RwSignal<Option<String>>,
    history: Callback<(), Vec<String>>,
    prompts_open: RwSignal<bool>,
    on_insert: Callback<String>,
) -> impl IntoView {
    let view = prefs::view();
    let send_with_ctrl = move || view.with(|view| view.send_with_ctrl);
    let mention = RwSignal::new(None::<Mention>);
    let mentioned = RwSignal::new(Vec::<String>::new());
    let mention_selected = RwSignal::new(0_usize);
    let mention_request = StoredValue::new(0_u64);
    let recalled = StoredValue::new(None::<usize>);
    let close_mentions = move || {
        mention_request.update_value(|request| *request += 1);
        mention.set(None);
        mentioned.set(Vec::new());
    };
    let look_up = move |text: &str| {
        let caret = input
            .get_untracked()
            .and_then(|field| field.selection_start().ok().flatten())
            .and_then(|caret| usize::try_from(caret).ok())
            .unwrap_or(usize::MAX);
        let found = mentions::mention_at(text, caret);
        let (Some(found), Some(session)) = (found, session.get_untracked()) else {
            close_mentions();
            return;
        };
        let query = found.query.clone();
        mention.set(Some(found));
        mention_selected.set(0);
        mention_request.update_value(|request| *request += 1);
        let request = mention_request.get_value();
        set_timeout(
            move || {
                if mention_request.try_get_value() != Some(request) {
                    return;
                }
                spawn_local(async move {
                    let files = crate::ipc::project_files(&session, &query)
                        .await
                        .unwrap_or_default();
                    if mention_request.try_get_value() == Some(request) {
                        mentioned.set(files);
                    }
                });
            },
            std::time::Duration::from_millis(120),
        );
    };
    let choose_file = move |path: &str| {
        let Some(found) = mention.get_untracked() else {
            return;
        };
        let (text, caret) = draft.with_untracked(|text| mentions::insert(text, &found, path));
        draft.set(text);
        close_mentions();
        request_animation_frame(move || {
            if let Some(field) = input.get_untracked() {
                let caret = u32::try_from(caret).unwrap_or(u32::MAX);
                let _ = field.focus();
                let _ = field.set_selection_range(caret, caret);
            }
        });
    };
    let recall = move |older: bool| -> bool {
        let past = history.run(());
        let current = draft.get_untracked();
        let browsing = recalled
            .get_value()
            .filter(|index| past.get(*index).is_some_and(|text| *text == current));
        let next = match (browsing, older) {
            (None, true) if current.is_empty() => past.len().checked_sub(1),
            (None, _) => return false,
            (Some(index), true) => Some(index.saturating_sub(1)),
            (Some(index), false) => (index + 1 < past.len()).then_some(index + 1),
        };
        recalled.set_value(next);
        let Some(index) = next else {
            draft.set(String::new());
            return browsing.is_some();
        };
        draft.set(past[index].clone());
        true
    };
    let file_input = NodeRef::<Input>::new();
    let dismissed = RwSignal::new(false);
    let selected = RwSignal::new(0usize);
    let suggestions = Memo::new(move |_| {
        if dismissed.get() {
            return Vec::new();
        }
        draft.with(|text| commands.with(|list| matching_commands(text, list)))
    });
    let choose = move |name: &str| {
        draft.set(format!("/{name} "));
        selected.set(0);
        if let Some(field) = input.get_untracked() {
            let _ = field.focus();
        }
    };
    let notice = RwSignal::new(None::<String>);
    let is_empty = move || draft.with(|text| text.trim().is_empty());
    let submit = move || {
        if loading.get_untracked() {
            return;
        }
        if draft.with_untracked(|text| text.trim().is_empty()) {
            return;
        }
        let mut text = draft.get_untracked();
        if text.trim() == "/" {
            dismissed.set(false);
            return;
        }
        if let Some(name) = text.strip_prefix('/') {
            let token = name.split_whitespace().next().unwrap_or_default();
            if let Some(command) = commands.with_untracked(|list| {
                list.iter()
                    .find(|entry| entry.name.eq_ignore_ascii_case(token))
                    .cloned()
            }) {
                if command.action
                    && !(token.eq_ignore_ascii_case("fork") && name.trim() != token)
                    && (generating.get_untracked()
                        || !files.with_untracked(Vec::is_empty)
                        || name.trim() != token)
                {
                    notice.set(Some("Use this command on its own, without attachments, after the response finishes.".into()));
                    return;
                }
                text.replace_range(1..=token.len(), &command.name);
            }
        }
        let attachments = files.get_untracked();
        let accepted = if generating.get_untracked() {
            on_queue.run((text, attachments))
        } else {
            on_send.run((text, attachments))
        };
        if accepted {
            draft.set(String::new());
            files.set(Vec::new());
            notice.set(None);
            close_mentions();
        }
    };
    let on_keydown = move |event: ev::KeyboardEvent| {
        if event.key() == "Enter" && event.ctrl_key() && !event.is_composing() && send_with_ctrl() {
            event.prevent_default();
            submit();
            return;
        }
        if event.is_composing()
            || event.shift_key()
            || event.alt_key()
            || event.ctrl_key()
            || event.meta_key()
        {
            return;
        }
        let key = event.key();
        let files_shown = mentioned.with_untracked(Vec::len);
        if files_shown > 0 {
            let current = mention_selected.get_untracked().min(files_shown - 1);
            match key.as_str() {
                "ArrowDown" | "ArrowUp" => {
                    event.prevent_default();
                    let step = if key == "ArrowDown" {
                        1
                    } else {
                        files_shown - 1
                    };
                    mention_selected.set((current + step) % files_shown);
                    return;
                }
                "Escape" => {
                    event.prevent_default();
                    event.stop_propagation();
                    close_mentions();
                    return;
                }
                "Tab" | "Enter" => {
                    event.prevent_default();
                    let path = mentioned.with_untracked(|files| files[current].clone());
                    choose_file(&path);
                    return;
                }
                _ => {}
            }
        }
        let count = suggestions.with_untracked(Vec::len);
        if count > 0 {
            let current = selected.get_untracked().min(count - 1);
            match key.as_str() {
                "ArrowDown" | "ArrowUp" => {
                    event.prevent_default();
                    event.stop_propagation();
                    let next = if key == "ArrowDown" {
                        (current + 1) % count
                    } else {
                        (current + count - 1) % count
                    };
                    selected.set(next);
                    if let Some(option) =
                        document().get_element_by_id(&format!("slash-option-{next}"))
                    {
                        option.scroll_into_view_with_bool(false);
                    }
                    return;
                }
                "Escape" => {
                    event.prevent_default();
                    event.stop_propagation();
                    dismissed.set(true);
                    return;
                }
                "Tab" | "Enter" => {
                    event.prevent_default();
                    let command = suggestions.with_untracked(|list| list[current].clone());
                    if key == "Enter"
                        && (command.action
                            || draft.with_untracked(|value| {
                                value[1..].eq_ignore_ascii_case(&command.name)
                            }))
                    {
                        draft.set(format!("/{}", command.name));
                        submit();
                    } else {
                        choose(&command.name);
                    }
                    return;
                }
                _ => {}
            }
        }
        if matches!(key.as_str(), "ArrowUp" | "ArrowDown") && recall(key == "ArrowUp") {
            event.prevent_default();
            return;
        }
        if key == "Enter" && !send_with_ctrl() {
            event.prevent_default();
            submit();
        }
    };
    let pick = move |_| {
        if let Some(element) = file_input.get_untracked() {
            element.click();
        }
    };
    view! {
        <form
            class="composer"
            aria-label="Send a message"
            on:submit=move |event: ev::SubmitEvent| {
                event.prevent_default();
                submit();
            }
            on:dragover=move |event: ev::DragEvent| event.prevent_default()
            on:drop=move |event: ev::DragEvent| {
                event.prevent_default();
                if let Some(data) = event.data_transfer()
                    && let Some(list) = data.files()
                {
                    add_files(files, &list, notice);
                }
            }
        >
            <h2 class="visually-hidden">"Message"</h2>
            <label class="visually-hidden" for="composer-input">
                "Message to Barry"
            </label>
            <Show when=move || !files.with(Vec::is_empty)>
                <ul class="attachment-tray" aria-label="Attachments">
                    <For each=move || files.get() key=|attachment| attachment_name(attachment) let:attachment>
                        {
                            let name = attachment_name(&attachment);
                            let shown = name.clone();
                            let label = name.clone();
                            let pasted = match &attachment {
                                Attachment::Inline { name, data, .. }
                                    if name.starts_with(PASTE_NAME) =>
                                {
                                    Some((name.clone(), data.clone()))
                                }
                                _ => None,
                            };
                            view! {
                                <li class="attachment-chip">
                                    <span>{shown}</span>
                                    {pasted.map(|(name, data)| view! {
                                        <button
                                            type="button"
                                            class="button button-quiet"
                                            title="Put the pasted text in the message instead"
                                            on:click=move |_| {
                                                files.update(|list| list.retain(|item| attachment_name(item) != name));
                                                on_insert.run(data.clone());
                                            }
                                        >
                                            "Insert as text"
                                        </button>
                                    })}
                                    <button
                                        type="button"
                                        class="attachment-remove"
                                        aria-label=format!("Remove attachment {label}")
                                        on:click=move |_| {
                                            let name = attachment_name(&attachment);
                                            files.update(|list| list.retain(|item| attachment_name(item) != name));
                                        }
                                    >
                                        "x"
                                    </button>
                                </li>
                            }
                        }
                    </For>
                </ul>
            </Show>
            <Show when=move || notice.get().is_some()>
                <p class="composer-error" role="alert">
                    {move || notice.get().unwrap_or_default()}
                </p>
            </Show>
            <Show when=move || !queued.with(Vec::is_empty)>
                <ul class="queued-list" aria-label="Queued messages">
                    <For each=move || queued.get() key=|message| message.id let:message>
                        {
                            let id = message.id;
                            let text = message.text.clone();
                            let count = message.attachments.len();
                            let label = if count == 0 {
                                text
                            } else {
                                format!("{text} (+{count})")
                            };
                            let timing = if message.waits_for_next_turn() {
                                "Next turn"
                            } else {
                                "Next step"
                            };
                            view! {
                                <li class="queued-item">
                                    <span class="queued-text">{label}</span>
                                    <span class="queued-timing">{timing}</span>
                                    <Show when=move || queued.with(|list| list.first().is_some_and(|first| first.id != id))>
                                        <button
                                            type="button"
                                            class="button button-quiet"
                                            title="Send this message before the one above it"
                                            on:click=move |_| queued.update(|list| move_up(list, id))
                                        >
                                            "Move up"
                                        </button>
                                    </Show>
                                    <button
                                        type="button"
                                        class="button button-quiet"
                                        on:click=move |_| on_edit_queued.run(id)
                                    >
                                        "Edit"
                                    </button>
                                    <button
                                        type="button"
                                        class="button button-quiet"
                                        on:click=move |_| on_remove_queued.run(id)
                                    >
                                        "Remove"
                                    </button>
                                </li>
                            }
                        }
                    </For>
                </ul>
            </Show>
            <SavedPrompts open=prompts_open draft=draft on_insert=on_insert />
            <Show when=move || !mentioned.with(Vec::is_empty)>
                <div class="slash-menu">
                    <div class="slash-heading">"Project files"</div>
                    <ul id="mention-options" role="listbox" aria-label="Project files">
                        <For each=move || mentioned.get().into_iter().enumerate() key=|row| row.clone() let((index, path))>
                            {
                                let shown = path.clone();
                                view! {
                                    <li role="presentation">
                                        <button type="button" role="option" tabindex="-1"
                                            id=format!("mention-option-{index}") class="slash-item"
                                            aria-selected=move || (mention_selected.get() == index).to_string()
                                            on:mousedown=move |event| event.prevent_default()
                                            on:click=move |_| choose_file(&path)>
                                            <span class="mention-path">{shown}</span>
                                        </button>
                                    </li>
                                }
                            }
                        </For>
                    </ul>
                </div>
            </Show>
            <Show when=move || !suggestions.with(Vec::is_empty)>
                <div class="slash-menu">
                    <div class="slash-heading">"Commands"</div>
                    <ul id="slash-options" role="listbox" aria-label="Commands">
                        <For each=move || suggestions.get().into_iter().enumerate() key=|(index,command)|(*index,command.name.clone(),command.description.clone(),command.source.clone()) let:row>
                            {let (index,command)=row;let name=command.name.clone();view!{
                                <li role="presentation">
                                    <button type="button" role="option" tabindex="-1"
                                        id=format!("slash-option-{index}") class="slash-item"
                                        aria-selected=move || selected.get()==index
                                        on:mousedown=move |event|event.prevent_default()
                                        on:click=move |_|{
                                            if command.action{draft.set(format!("/{name}"));submit();}else{choose(&name);}
                                        }>
                                        <span class="slash-name">{format!("/{}",command.name)}</span>
                                        <span class="slash-description">{command.description}</span>
                                        <span class="slash-source">{command.source}</span>
                                    </button>
                                </li>
                            }}
                        </For>
                    </ul>
                    <div class="slash-help">"↑ ↓ Navigate · Enter select · Tab complete · Esc dismiss"</div>
                </div>
            </Show>
            <div class="composer-row">
                <textarea
                    id="composer-input"
                    class="composer-input"
                    rows="1"
                    autofocus=move || !compact_layout.get()
                    placeholder=move || if compact_layout.get() {"Message"} else {""}
                    aria-describedby="composer-hint"
                    aria-autocomplete="list"
                    aria-controls=move || {
                        if mentioned.with(Vec::is_empty) {
                            (!suggestions.with(Vec::is_empty)).then_some("slash-options")
                        } else {
                            Some("mention-options")
                        }
                    }
                    aria-activedescendant=move || {
                        if mentioned.with(Vec::is_empty) {
                            (!suggestions.with(Vec::is_empty)).then(|| format!("slash-option-{}", selected.get()))
                        } else {
                            Some(format!("mention-option-{}", mention_selected.get()))
                        }
                    }
                    node_ref=input
                    prop:value=move || draft.get()
                    on:input=move |event| {
                        let text = event_target_value(&event);
                        dismissed.set(false);
                        selected.set(0);
                        look_up(&text);
                        draft.set(text);
                    }
                    on:blur=move |_| close_mentions()
                    on:keydown=on_keydown
                    on:paste=move |event: ev::ClipboardEvent| {
                        if let Some(data) = event.clipboard_data() {
                            if let Some(list) = data.files()
                                && list.length() > 0
                            {
                                event.prevent_default();
                                add_files(files, &list, notice);
                                return;
                            }
                            let items = data.items();
                            let mut found = false;
                            for index in 0..items.length() {
                                let Some(item) = items.get(index) else {
                                    continue;
                                };
                                if item.kind() != "file" {
                                    continue;
                                }
                                if let Ok(Some(file)) = item.get_as_file() {
                                    found = true;
                                    add_file(files, file, notice);
                                }
                            }
                            if found {
                                event.prevent_default();
                                return;
                            }
                            if let Ok(text) = data.get_data("text/plain")
                                && long_paste(&text)
                            {
                                event.prevent_default();
                                files.update(|list| {
                                    let name = pasted_name(list);
                                    list.push(Attachment::Inline {
                                        name,
                                        media_type: String::new(),
                                        data: text,
                                    });
                                });
                            }
                        }
                    }
                ></textarea>
                <div class="composer-actions">
                    <button type="button" class="button microphone-button"
                        class:button-stop=move||recording.get()
                        aria-pressed=move||recording.get().to_string()
                        aria-label=move||if recording.get(){"Stop dictation"}else{"Start microphone dictation"}
                        title=move||if recording.get(){"Stop dictation"}else{"Dictate a message"}
                        disabled=move||loading.get()&&!recording.get()
                        on:click=move |_|on_dictate.run(())>
                        {move||if recording.get(){view!{<Icon name=IconName::Stop />}}else{view!{<Icon name=IconName::Microphone />}}}
                    </button>
                {move || {
                    if generating.get() {
                        view! {
                            <div class="composer-actions">
                                <button
                                    type="button"
                                    class="button button-stop"
                                    aria-keyshortcuts="Control+Period"
                                    on:click=move |_| on_stop.run(())
                                >
                                    <Icon name=IconName::Stop />
                                    <span>"Stop"</span>
                                    <span class="visually-hidden">" generating"</span>
                                </button>
                                <button
                                    type="submit"
                                    class="button button-primary"
                                    aria-disabled=move || if is_empty() || loading.get() { "true" } else { "false" }
                                >
                                    <Icon name=IconName::Send />
                                    <span>"Queue"</span>
                                    <span class="visually-hidden">" message for the agent"</span>
                                </button>
                            </div>
                        }
                            .into_any()
                    } else {
                        view! {
                            <button
                                type="submit"
                                class="button button-primary"
                                aria-disabled=move || if is_empty() || loading.get() { "true" } else { "false" }
                                aria-describedby=move || {
                                    if loading.get() {
                                        Some("composer-loading")
                                    } else {
                                        is_empty().then_some("send-reason")
                                    }
                                }
                            >
                                <Icon name=IconName::Send />
                                <span>"Send"</span>
                                <span class="visually-hidden">" message"</span>
                            </button>
                        }
                            .into_any()
                    }
                }}
                </div>
            </div>
            <input
                type="file"
                multiple
                class="attachment-input visually-hidden"
                aria-label="Choose files to attach"
                tabindex="-1"
                node_ref=file_input
                on:change=move |_| {
                    if let Some(element) = file_input.get_untracked()
                        && let Some(list) = element.files()
                    {
                        add_files(files, &list, notice);
                        element.set_value("");
                    }
                }
            />
            <div class="composer-bar">
                <button
                    type="button"
                    class="button button-quiet"
                    aria-label="Attach a file"
                    on:click=pick
                >
                    <Icon name=IconName::File />
                </button>
                <button
                    type="button"
                    class="button button-quiet prompts-open"
                    aria-expanded=move || prompts_open.get().to_string()
                    on:click=move |_| prompts_open.update(|open| *open = !*open)
                >
                    "Prompts"
                </button>
                {move || draft.with(|text| size_label(text)).map(|label| view! { <p class="composer-count">{label}</p> })}
                <p class="composer-hint" id="composer-hint">
                    {move || {
                        if send_with_ctrl() {
                            "Type / for commands and @ for files. Ctrl+Enter to send, Enter for a new line."
                        } else if generating.get() {
                            "Enter to queue. The agent reads text at its next step; files and commands wait for the next turn. Shift+Enter for a new line."
                        } else {
                            "Type / for commands and @ for files. Enter to send, Shift+Enter for a new line. Paste or drop a file to attach it."
                        }
                    }}
                </p>
                <span class="visually-hidden" id="send-reason">
                    "Type a message to send"
                </span>
                <p class="composer-loading" id="composer-loading" role="status">
                    {move || loading.get().then_some("Conversation is loading")}
                </p>
            </div>
        </form>
    }
}

pub(crate) fn attachment_name(attachment: &Attachment) -> String {
    match attachment {
        Attachment::Path { path } => path.rsplit(['\\', '/']).next().unwrap_or(path).to_owned(),
        Attachment::Inline { name, .. } => name.clone(),
    }
}

fn add_files(
    files: RwSignal<Vec<Attachment>>,
    list: &web_sys::FileList,
    notice: RwSignal<Option<String>>,
) {
    for index in 0..list.length() {
        if let Some(file) = list.get(index) {
            add_file(files, file, notice);
        }
    }
}

fn add_file(
    files: RwSignal<Vec<Attachment>>,
    file: web_sys::File,
    notice: RwSignal<Option<String>>,
) {
    let media_type = file.type_();
    let image = media_type.starts_with("image/");
    let binary = media_type.starts_with("video/")
        || media_type.starts_with("audio/")
        || media_type == "application/pdf";
    let limit = if image {
        25_000_000.0
    } else if binary {
        12_000_000.0
    } else {
        200_000.0
    };
    let name = file.name();
    if file.size() > limit {
        let megabytes = if image {
            "25"
        } else if binary {
            "12"
        } else {
            "0.2"
        };
        notice.set(Some(format!(
            "{name} is too large; the limit is {megabytes} MB"
        )));
        return;
    }
    let message = notice;
    spawn_local(async move {
        match read_file(file, image).await {
            Some(attachment) => {
                files.update(|list| list.push(attachment));
                message.set(None);
            }
            None => message.set(Some(format!("{name} could not be read"))),
        }
    });
}

async fn read_file(file: web_sys::File, image: bool) -> Option<Attachment> {
    let name = file.name();
    let media_type = file.type_();
    if image {
        return read_image(file).await;
    }
    if textual(&media_type) {
        if let Some(text) = read_text(&file).await {
            return Some(Attachment::Inline {
                name,
                media_type: String::new(),
                data: text,
            });
        }
        if media_type.is_empty() {
            return binary_attachment(file, name, "application/octet-stream").await;
        }
        return None;
    }
    binary_attachment(file, name, &media_type).await
}

async fn binary_attachment(
    file: web_sys::File,
    name: String,
    media_type: &str,
) -> Option<Attachment> {
    let data_url = read_data_url(&file).await?;
    let (_, data) = data_url.split_once(',')?;
    Some(Attachment::Inline {
        name,
        media_type: media_type.to_owned(),
        data: data.to_owned(),
    })
}

fn textual(media_type: &str) -> bool {
    media_type.is_empty()
        || media_type.starts_with("text/")
        || matches!(
            media_type,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-javascript"
                | "application/x-yaml"
                | "application/yaml"
                | "application/toml"
                | "application/sql"
        )
}

const MAX_IMAGE_CHARS: usize = 4_500_000;
const MAX_IMAGE_EDGE: u32 = 1_568;

async fn read_image(file: web_sys::File) -> Option<Attachment> {
    let name = file.name();
    let data_url = read_data_url(&file).await?;
    if let Some(attachment) = inline_from_data_url(&name, &data_url)
        && data_url.len() <= MAX_IMAGE_CHARS
    {
        return Some(attachment);
    }
    let image = load_image(&data_url).await?;
    let (width, height) = (image.natural_width(), image.natural_height());
    if width == 0 || height == 0 {
        return inline_from_data_url(&name, &data_url);
    }
    let longest = f64::from(width.max(height));
    let mut edge = f64::from(MAX_IMAGE_EDGE).min(longest);
    let mut quality = 0.9_f64;
    for attempt in 0..5 {
        if let Some(encoded) = encode_image(&image, edge, quality)
            && encoded.len() <= MAX_IMAGE_CHARS
        {
            return inline_from_data_url(&name, &encoded);
        }
        if attempt < 2 {
            quality = (quality - 0.15).max(0.55);
        } else {
            edge = (edge * 0.8).max(768.0);
        }
    }
    None
}

fn inline_from_data_url(name: &str, data_url: &str) -> Option<Attachment> {
    let (head, data) = data_url.split_once(',')?;
    if !head.starts_with("data:image/") {
        return None;
    }
    let media_type = head.strip_prefix("data:")?.split(';').next()?.to_owned();
    Some(Attachment::Inline {
        name: name.to_owned(),
        media_type,
        data: data.to_owned(),
    })
}

async fn load_image(data_url: &str) -> Option<web_sys::HtmlImageElement> {
    let image = web_sys::HtmlImageElement::new().ok()?;
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let loaded = image.clone();
        let onload = Closure::once_into_js(move || {
            let _ = resolve.call0(&JsValue::NULL);
            let _ = &loaded;
        });
        let onerror = Closure::once_into_js(move || {
            let _ = reject.call0(&JsValue::NULL);
        });
        image.set_onload(Some(onload.unchecked_ref()));
        image.set_onerror(Some(onerror.unchecked_ref()));
        image.set_src(data_url);
    });
    JsFuture::from(promise).await.ok()?;
    Some(image)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn encode_image(image: &web_sys::HtmlImageElement, edge: f64, quality: f64) -> Option<String> {
    let width = f64::from(image.natural_width());
    let height = f64::from(image.natural_height());
    let longest = width.max(height);
    let scale = (edge / longest).min(1.0);
    let target_width = (width * scale).round().max(1.0);
    let target_height = (height * scale).round().max(1.0);
    let document = web_sys::window()?.document()?;
    let canvas = document
        .create_element("canvas")
        .ok()?
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .ok()?;
    canvas.set_width(u32::try_from(target_width as u64).ok()?);
    canvas.set_height(u32::try_from(target_height as u64).ok()?);
    let context = canvas
        .get_context("2d")
        .ok()??
        .dyn_into::<web_sys::CanvasRenderingContext2d>()
        .ok()?;
    context
        .draw_image_with_html_image_element_and_dw_and_dh(
            image,
            0.0,
            0.0,
            target_width,
            target_height,
        )
        .ok()?;
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &options,
        &JsValue::from_str("quality"),
        &JsValue::from_f64(quality),
    );
    canvas
        .to_data_url_with_type_and_encoder_options("image/webp", &options)
        .ok()
        .or_else(|| canvas.to_data_url_with_type("image/png").ok())
}

pub(crate) async fn read_text(file: &web_sys::File) -> Option<String> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let Ok(reader) = web_sys::FileReader::new() else {
            let _ = reject.call0(&JsValue::NULL);
            return;
        };
        let loaded = reader.clone();
        let onload = Closure::once_into_js(move || {
            let value = loaded.result().unwrap_or(JsValue::NULL);
            let _ = resolve.call1(&JsValue::NULL, &value);
        });
        let onerror = Closure::once_into_js(move || {
            let _ = reject.call0(&JsValue::NULL);
        });
        reader.set_onload(Some(onload.unchecked_ref()));
        reader.set_onerror(Some(onerror.unchecked_ref()));
        let _ = reader.read_as_text(file);
    });
    JsFuture::from(promise).await.ok()?.as_string()
}

async fn read_data_url(file: &web_sys::File) -> Option<String> {
    let promise = js_sys::Promise::new(&mut |resolve, reject| {
        let Ok(reader) = web_sys::FileReader::new() else {
            let _ = reject.call0(&JsValue::NULL);
            return;
        };
        let loaded = reader.clone();
        let onload = Closure::once_into_js(move || {
            let value = loaded.result().unwrap_or(JsValue::NULL);
            let _ = resolve.call1(&JsValue::NULL, &value);
        });
        let onerror = Closure::once_into_js(move || {
            let _ = reject.call0(&JsValue::NULL);
        });
        reader.set_onload(Some(onload.unchecked_ref()));
        reader.set_onerror(Some(onerror.unchecked_ref()));
        let _ = reader.read_as_data_url(file);
    });
    JsFuture::from(promise).await.ok()?.as_string()
}
