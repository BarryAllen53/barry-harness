use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    components::announcer::Announcements,
    ipc::{self, UpdatePhase, UpdateStatus},
    logic::{
        announcer::Urgency,
        updates::{
            self, Action, Banner, Failure, Summary, apply_available, apply_progress, banner,
            begin_check, begin_install, summarize,
        },
    },
};

#[derive(Clone, Copy)]
pub struct Updates {
    phase: RwSignal<UpdatePhase>,
    current_version: RwSignal<String>,
    failure: RwSignal<Option<Failure>>,
    dismissed: RwSignal<Option<String>>,
    turn_running: Signal<bool>,
    announcements: Announcements,
}

impl Updates {
    pub fn new(turn_running: Signal<bool>, announcements: Announcements) -> Self {
        Self {
            phase: RwSignal::new(UpdatePhase::Idle),
            current_version: RwSignal::new(env!("CARGO_PKG_VERSION").to_owned()),
            failure: RwSignal::new(None),
            dismissed: RwSignal::new(None),
            turn_running,
            announcements,
        }
    }

    pub fn follow(self) {
        self.reload();
        StoredValue::new_local(ipc::listen_update_available(move |event| {
            self.change_phase(|phase| {
                Some(apply_available(
                    phase,
                    event.version.clone(),
                    event.notes.clone(),
                ))
            });
        }));
        StoredValue::new_local(ipc::listen_update_progress(move |event| {
            let applied =
                self.change_phase(|phase| apply_progress(phase, event.downloaded, event.total));
            if !applied {
                self.reload();
            }
        }));
        let announcement = Memo::new(move |_| self.summary().get().announcement());
        Effect::new(move |_| {
            if let Some(text) = announcement.get() {
                self.announcements.say(text, Urgency::Terminal);
            }
        });
    }

    pub fn summary(self) -> Memo<Summary> {
        Memo::new(move |_| {
            self.phase.with(|phase| {
                self.failure
                    .with(|failure| summarize(phase, failure.as_ref()))
            })
        })
    }

    pub fn current_version(self) -> String {
        self.current_version.get()
    }

    pub fn turn_running(self) -> bool {
        self.turn_running.get()
    }

    pub fn check(self) {
        if !self.change_phase(begin_check) {
            return;
        }
        self.failure.set(None);
        spawn_local(async move {
            match ipc::update_check().await {
                Ok(status) => {
                    if status.phase == UpdatePhase::UpToDate {
                        self.announcements
                            .say(updates::UP_TO_DATE, Urgency::Terminal);
                    }
                    self.apply(status);
                }
                Err(error) => {
                    self.fail(Action::Check, error.message);
                    self.reload();
                }
            }
        });
    }

    pub fn install(self) {
        if self.turn_running.get_untracked() || !self.change_phase(begin_install) {
            return;
        }
        self.failure.set(None);
        spawn_local(async move {
            if let Err(error) = ipc::update_install().await {
                self.fail(Action::Install, error.message);
            }
            self.reload();
        });
    }

    fn later(self) {
        self.dismissed.set(self.available_version());
        self.failure.set(None);
    }

    fn available_version(self) -> Option<String> {
        self.phase.with(|phase| match phase {
            UpdatePhase::Available { version, .. } => Some(version.clone()),
            _ => None,
        })
    }

    fn fail(self, action: Action, message: String) {
        self.failure.set(Some(Failure { action, message }));
    }

    fn reload(self) {
        spawn_local(async move {
            match ipc::update_status().await {
                Ok(status) => self.apply(status),
                Err(error) => {
                    leptos::logging::warn!("update status could not be read: {}", error.message);
                }
            }
        });
    }

    fn change_phase(self, change: impl FnOnce(&UpdatePhase) -> Option<UpdatePhase>) -> bool {
        let Some(next) = self.phase.with_untracked(change) else {
            return false;
        };
        self.phase.set(next);
        true
    }

    fn apply(self, status: UpdateStatus) {
        self.current_version.set(status.current_version);
        self.phase.set(status.phase);
    }

    fn banner(self) -> Memo<Option<Banner>> {
        let summary = self.summary();
        Memo::new(move |_| {
            summary.with(|summary| {
                self.dismissed.with(|dismissed| {
                    banner(summary, dismissed.as_deref(), self.turn_running.get())
                })
            })
        })
    }
}

#[component]
pub fn UpdateProgress(percent: Option<u8>, label_id: &'static str) -> impl IntoView {
    view! {
        <div
            class="update-progress"
            class:is-indeterminate=percent.is_none()
            role="progressbar"
            aria-labelledby=label_id
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow=percent.map(|value| value.to_string())
        >
            <div class="update-progress-fill" style=percent.map(|value| format!("width: {value}%"))></div>
        </div>
    }
}

#[component]
pub fn UpdateBanner(updates: Updates) -> impl IntoView {
    let root = NodeRef::<html::Section>::new();
    let banner = updates.banner();
    let focus_banner = move || {
        if let Some(element) = root.get_untracked()
            && let Err(error) = element.focus()
        {
            leptos::logging::warn!("could not focus the update banner: {error:?}");
        }
    };
    view! {
        <Show when=move || banner.get().is_some()>
            <section class="update-banner" aria-label="Software update" tabindex="-1" node_ref=root>
                {move || {
                    banner
                        .get()
                        .map(|current| match current {
                            Banner::Offer { version, blocked } => {
                                view! {
                                    <p class="update-text">{format!("Barry Harness {version} is available")}</p>
                                    <UpdateActions
                                        label="Update now"
                                        blocked=blocked
                                        on_run=Callback::new(move |()| {
                                            updates.install();
                                            focus_banner();
                                        })
                                        on_later=Callback::new(move |()| updates.later())
                                    />
                                }
                                    .into_any()
                            }
                            Banner::Downloading { percent } => {
                                view! {
                                    <p class="update-text" id="update-banner-label">"Downloading update…"</p>
                                    <div class="update-meter">
                                        <UpdateProgress percent=percent label_id="update-banner-label" />
                                        {percent
                                            .map(|value| view! { <span class="update-percent">{format!("{value}%")}</span> })}
                                    </div>
                                }
                                    .into_any()
                            }
                            Banner::Installing => {
                                view! {
                                    <p class="update-text" id="update-banner-label">"Installing — Barry will restart"</p>
                                    <div class="update-meter">
                                        <UpdateProgress percent=None label_id="update-banner-label" />
                                    </div>
                                }
                                    .into_any()
                            }
                            Banner::Failed { message, blocked } => {
                                view! {
                                    <p class="update-text">{message}</p>
                                    <UpdateActions
                                        label="Retry"
                                        blocked=blocked
                                        on_run=Callback::new(move |()| {
                                            updates.install();
                                            focus_banner();
                                        })
                                        on_later=Callback::new(move |()| updates.later())
                                    />
                                }
                                    .into_any()
                            }
                        })
                }}
            </section>
        </Show>
    }
}

#[component]
fn UpdateActions(
    label: &'static str,
    blocked: bool,
    on_run: Callback<()>,
    on_later: Callback<()>,
) -> impl IntoView {
    view! {
        <div class="update-actions">
            <button
                type="button"
                class="button button-primary"
                aria-disabled=blocked.then_some("true")
                aria-describedby=blocked.then_some("update-banner-hint")
                on:click=move |_| {
                    if !blocked {
                        on_run.run(());
                    }
                }
            >
                {label}
            </button>
            <button type="button" class="button button-quiet" on:click=move |_| on_later.run(())>
                "Later"
            </button>
        </div>
        {blocked.then(|| view! { <p class="update-hint" id="update-banner-hint">{updates::BUSY_HINT}</p> })}
    }
}
