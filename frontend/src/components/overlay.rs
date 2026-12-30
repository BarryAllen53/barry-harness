use leptos::{ev, html::Dialog, prelude::*};

#[component]
pub fn Overlay(
    open: RwSignal<bool>,
    label: &'static str,
    #[prop(optional)] class: &'static str,
    children: ChildrenFn,
) -> impl IntoView {
    let dialog = NodeRef::<Dialog>::new();
    let children = StoredValue::new(children);
    Effect::new(move |_| {
        let Some(dialog) = dialog.get() else {
            return;
        };
        if open.get() {
            if !dialog.open()
                && let Err(error) = dialog.show_modal()
            {
                report_warn!("the {label} window could not be opened: {error:?}");
            }
        } else if dialog.open() {
            dialog.close();
        }
    });
    let on_keydown = move |event: ev::KeyboardEvent| {
        if event.key() == "Escape" {
            event.stop_propagation();
        }
    };
    view! {
        <dialog
            class=format!("overlay {class}")
            aria-label=label
            node_ref=dialog
            on:close=move |_| open.set(false)
            on:keydown=on_keydown
        >
            <Show when=move || open.get()>
                <div class="overlay-head">
                    <h2 class="screen-title">{label}</h2>
                    <button type="button" class="button button-quiet" on:click=move |_| open.set(false)>"Close"</button>
                </div>
                {children.with_value(|children| children())}
            </Show>
        </dialog>
    }
}
