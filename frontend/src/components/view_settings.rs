use leptos::prelude::*;

use crate::logic::prefs::{View, Width, view};

fn toggle(
    label: &'static str,
    read: fn(&View) -> bool,
    write: fn(&mut View, bool),
) -> impl IntoView {
    let prefs = view();
    view! {
        <label class="field field-inline">
            <input
                type="checkbox"
                prop:checked=move || prefs.with(read)
                on:change=move |event| {
                    let on = event_target_checked(&event);
                    prefs.update(|prefs| write(prefs, on));
                }
            />
            <span>{label}</span>
        </label>
    }
}

#[component]
pub fn ViewSettings() -> impl IntoView {
    let prefs = view();
    view! {
        <fieldset class="settings-group">
            <legend>"Conversation view"</legend>
            <label class="field">
                <span>"Conversation width"</span>
                <select
                    prop:value=move || prefs.with(|prefs| prefs.width.value())
                    on:change=move |event| {
                        let width = Width::from_value(&event_target_value(&event));
                        prefs.update(|prefs| prefs.width = width);
                    }
                >
                    {Width::ALL
                        .into_iter()
                        .map(|(width, value, label)| {
                            view! { <option value=value selected=move || prefs.with(|prefs| prefs.width == width)>{label}</option> }
                        })
                        .collect_view()}
                </select>
            </label>
            {toggle(
                "Keep the steps open after a reply finishes",
                |prefs| prefs.keep_work_open,
                |prefs, on| prefs.keep_work_open = on,
            )}
            {toggle(
                "Wrap long lines in code blocks",
                |prefs| prefs.wrap_code,
                |prefs, on| prefs.wrap_code = on,
            )}
            {toggle(
                "Send with Ctrl+Enter, and use Enter for a new line",
                |prefs| prefs.send_with_ctrl,
                |prefs, on| prefs.send_with_ctrl = on,
            )}
            {toggle(
                "Read replies aloud when they finish",
                |prefs| prefs.read_replies,
                |prefs, on| prefs.read_replies = on,
            )}
            <p class="settings-note">"These choices apply right away and are kept on this device."</p>
        </fieldset>
    }
}
