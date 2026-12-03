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
    components::icon::{Icon, IconName},
    logic::queue::QueuedMessage,
};

#[component]
#[allow(clippy::too_many_lines)]
pub fn Composer(
    generating: Signal<bool>,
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
) -> impl IntoView {
    let file_input = NodeRef::<Input>::new();
    let notice = RwSignal::new(None::<String>);
    let is_empty = move || draft.with(|text| text.trim().is_empty());
    let submit = move || {
        if loading.get_untracked() {
            return;
        }
        if draft.with_untracked(|text| text.trim().is_empty()) {
            return;
        }
        let text = draft.get_untracked();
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
        }
    };
    let on_keydown = move |event: ev::KeyboardEvent| {
        if event.key() == "Enter" && !event.shift_key() && !event.is_composing() {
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
                            view! {
                                <li class="attachment-chip">
                                    <span>{shown}</span>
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
                            view! {
                                <li class="queued-item">
                                    <span class="queued-text">{label}</span>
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
            <div class="composer-row">
                <textarea
                    id="composer-input"
                    class="composer-input"
                    rows="1"
                    autofocus
                    aria-describedby="composer-hint"
                    node_ref=input
                    prop:value=move || draft.get()
                    on:input=move |event| draft.set(event_target_value(&event))
                    on:keydown=on_keydown
                    on:paste=move |event: ev::ClipboardEvent| {
                        if let Some(data) = event.clipboard_data()
                            && let Some(list) = data.files()
                            && list.length() > 0
                        {
                            event.prevent_default();
                            add_files(files, &list, notice);
                        }
                    }
                ></textarea>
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
                                    <span class="visually-hidden">" message for the next step"</span>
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
                <p class="composer-hint" id="composer-hint">
                    {move || {
                        if generating.get() {
                            "Enter to queue this message for the next step. Shift+Enter for a new line."
                        } else {
                            "Enter to send, Shift+Enter for a new line. Paste or drop a file to attach it."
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

fn attachment_name(attachment: &Attachment) -> String {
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
        let Some(file) = list.get(index) else {
            continue;
        };
        let image = file.type_().starts_with("image/");
        let limit = if image { 5_000_000.0 } else { 200_000.0 };
        let name = file.name();
        if file.size() > limit {
            let megabytes = if image { "5" } else { "0.2" };
            notice.set(Some(format!(
                "{name} is too large; the limit is {megabytes} MB"
            )));
            continue;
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
}

async fn read_file(file: web_sys::File, image: bool) -> Option<Attachment> {
    let name = file.name();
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
        let _ = if image {
            reader.read_as_data_url(&file)
        } else {
            reader.read_as_text(&file)
        };
    });
    let value = JsFuture::from(promise).await.ok()?;
    let text = value.as_string()?;
    if image {
        let (head, data) = text.split_once(',')?;
        let media_type = head.strip_prefix("data:")?.split(';').next()?.to_owned();
        Some(Attachment::Inline {
            name,
            media_type,
            data: data.to_owned(),
        })
    } else {
        Some(Attachment::Inline {
            name,
            media_type: String::new(),
            data: text,
        })
    }
}
