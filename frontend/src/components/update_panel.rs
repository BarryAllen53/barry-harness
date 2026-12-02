use leptos::prelude::*;

use crate::{
    components::update_banner::{UpdateProgress, Updates},
    logic::updates::{self, Action, Summary},
};

#[component]
pub fn UpdatePanel(updates: Updates) -> impl IntoView {
    let summary = updates.summary();
    let check_blocked = move || !summary.with(Summary::can_check);
    view! {
        <div class="update-panel">
            <p class="settings-note">{move || format!("Barry Harness {}", updates.current_version())}</p>
            <div class="update-panel-row">
                <button
                    type="button"
                    class="button"
                    aria-disabled=move || check_blocked().then_some("true")
                    on:click=move |_| updates.check()
                >
                    "Check for updates"
                </button>
                {move || {
                    summary
                        .with(|current| match current {
                            Summary::Idle => None,
                            Summary::Checking => Some(status_line("Checking for updates…")),
                            Summary::UpToDate => Some(status_line(updates::UP_TO_DATE)),
                            Summary::Available { version } => {
                                Some(status_line(format!("Barry Harness {version} is available.")))
                            }
                            Summary::Downloading { .. } => Some(status_label("Downloading update…")),
                            Summary::Installing => Some(status_label("Installing — Barry will restart")),
                            Summary::Failed { message, .. } => Some(status_line(message.clone())),
                        })
                }}
            </div>
            {move || {
                summary
                    .with(|current| match current {
                        Summary::Downloading { percent } => {
                            Some(
                                view! {
                                    <div class="update-meter">
                                        <UpdateProgress percent=*percent label_id="update-panel-label" />
                                        {percent
                                            .map(|value| view! { <span class="update-percent">{format!("{value}%")}</span> })}
                                    </div>
                                }
                                    .into_any(),
                            )
                        }
                        Summary::Installing => {
                            Some(
                                view! {
                                    <div class="update-meter">
                                        <UpdateProgress percent=None label_id="update-panel-label" />
                                    </div>
                                }
                                    .into_any(),
                            )
                        }
                        Summary::Available { .. } => Some(install_button(updates, "Install update")),
                        Summary::Failed { action: Action::Install, .. } => {
                            Some(install_button(updates, "Retry"))
                        }
                        _ => None,
                    })
            }}
        </div>
    }
}

fn status_line(text: impl IntoView + 'static) -> AnyView {
    view! { <p class="update-status">{text}</p> }.into_any()
}

fn status_label(text: &'static str) -> AnyView {
    view! {
        <p class="update-status" id="update-panel-label">
            {text}
        </p>
    }
    .into_any()
}

fn install_button(updates: Updates, label: &'static str) -> AnyView {
    let blocked = move || updates.turn_running();
    view! {
        <div class="update-actions">
            <button
                type="button"
                class="button button-primary"
                aria-disabled=move || blocked().then_some("true")
                aria-describedby="update-panel-hint"
                on:click=move |_| updates.install()
            >
                {label}
            </button>
        </div>
        <Show when=blocked>
            <p class="update-hint" id="update-panel-hint">
                {updates::BUSY_HINT}
            </p>
        </Show>
    }
    .into_any()
}
