use super::{AssistantState, Chat, ipc};
use crate::components::conversation::{approval_card, question_section};
use bh_types::ipc::CloseReason;
use leptos::{prelude::*, task::spawn_local};

#[derive(Clone)]
struct Job {
    id: String,
    label: String,
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
}
#[derive(Clone, Copy)]
pub(super) struct Panel {
    chat: Chat,
    active: RwSignal<Option<String>>,
    draft: RwSignal<String>,
    settings: RwSignal<Option<ipc::Settings>>,
    refresh: Callback<()>,
    jobs: RwSignal<Vec<Job>>,
    notice: RwSignal<String>,
    copyable: RwSignal<Option<String>>,
    watching: RwSignal<Option<String>>,
    pub(super) recording: RwSignal<Option<String>>,
    checking: StoredValue<bool>,
    polling: StoredValue<bool>,
    busy: RwSignal<bool>,
}
fn command(text: &str) -> Option<(&str, &str)> {
    let body = text.trim().strip_prefix('/')?;
    let (token, arg) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
    let arg = arg.trim();
    match token {
        "btw" | "goal" | "batch" | "watch" | "voice" | "context" | "autocompact" | "share" => {
            Some((token, arg))
        }
        "fork" if !arg.is_empty() => Some((token, arg)),
        _ => None,
    }
}
impl Panel {
    pub(super) fn new(
        chat: &Chat,
        active: RwSignal<Option<String>>,
        draft: RwSignal<String>,
        settings: RwSignal<Option<ipc::Settings>>,
        refresh: Callback<()>,
    ) -> Self {
        let panel = Self {
            chat: *chat,
            active,
            draft,
            settings,
            refresh,
            jobs: RwSignal::new(Vec::new()),
            notice: RwSignal::new(String::new()),
            copyable: RwSignal::new(None),
            watching: RwSignal::new(None),
            recording: RwSignal::new(None),
            checking: StoredValue::new(false),
            polling: StoredValue::new(false),
            busy: RwSignal::new(false),
        };
        Effect::new(move |_| {
            let id = active.get();
            panel.notice.set(String::new());
            if let Some(old) = panel
                .recording
                .get_untracked()
                .filter(|s| Some(s) != id.as_ref())
            {
                spawn_local(async move {
                    let _ = ipc::workflow(
                        &old,
                        if ipc::remote_mode() {
                            "/voice cancel"
                        } else {
                            "/voice stop"
                        },
                    )
                    .await;
                });
            }
            if let Some(old) = panel
                .watching
                .get_untracked()
                .filter(|s| Some(s) != id.as_ref())
            {
                panel.watching.set(None);
                spawn_local(async move {
                    let _ = ipc::workflow(&old, "/watch off").await;
                });
            }
        });
        panel
    }
    pub(super) fn submit(self, text: &str, files: bool) -> Option<bool> {
        let (name, arg) = command(text)?;
        let Some(id) = self.active.get_untracked() else {
            return Some(false);
        };
        if files || self.busy.get_untracked() {
            self.notice
                .set("Finish the pending command and remove attachments first.".into());
            return Some(false);
        }
        if name == "voice" {
            self.toggle_voice();
            return Some(true);
        }
        if name == "goal" && self.chat.generating.get_untracked() && !matches!(arg, "clear" | "") {
            self.notice
                .set("Stop the active response before setting a new goal.".into());
            return Some(false);
        }
        if name == "batch"
            && self.jobs.with_untracked(|jobs| {
                jobs.iter()
                    .any(|job| job.state.with_untracked(|s| s.view.outcome().is_none()))
            })
        {
            self.notice.set(
                "Wait for running background tasks to finish before starting another batch.".into(),
            );
            return Some(false);
        }
        let line = text.to_owned();
        self.busy.set(true);
        self.notice.set(format!("Running /{name}…"));
        spawn_local(async move {
            self.run(id, line).await;
            self.busy.set(false);
        });
        Some(true)
    }
    pub(super) fn toggle_voice(self) {
        let Some(id) = self.active.get_untracked() else {
            return;
        };
        if self.recording.get_untracked().is_some() {
            self.notice.set("Transcribing locally…".into());
            spawn_local(async move {
                if let Err(e) = ipc::workflow(&id, "/voice stop").await {
                    self.notice.set(e.message);
                }
            });
            return;
        }
        if self.checking.get_value() {
            return;
        }
        self.checking.set_value(true);
        self.notice.set("Checking local speech files…".into());
        spawn_local(async move {
            let status = ipc::workflow(&id, "/voice status").await;
            self.checking.set_value(false);
            if self.active.get_untracked().as_ref() != Some(&id) {
                return;
            }
            match status {
                Ok(reply) if reply.ready == Some(true) => {}
                Ok(_) => {
                    self.notice.set(
                        "Open Settings → Dictation to install the local speech model first.".into(),
                    );
                    return;
                }
                Err(e) => {
                    self.notice.set(e.message);
                    return;
                }
            }
            self.recording.set(Some(id.clone()));
            let seconds = self
                .settings
                .with_untracked(|s| s.as_ref().map_or(120, |v| v.dictation.seconds));
            if ipc::remote_mode() {
                self.notice.set(format!("Allow microphone access to record up to {seconds} seconds. Stop to transcribe on your Barry computer."));
            } else {
                self.notice.set(format!("Recording from your microphone for up to {seconds} seconds. Select Stop dictation to transcribe."));
            }
            self.run(id, "/voice".into()).await;
            self.recording.set(None);
        });
    }
    pub(super) fn say(self, text: String) {
        self.copyable.set(None);
        self.notice.set(text);
    }

    pub(super) fn poll(self) {
        if self.polling.get_value()
            || self.busy.get_untracked()
            || self.chat.generating.get_untracked()
            || !self.draft.with_untracked(String::is_empty)
        {
            return;
        }
        if let Some(id) = self.watching.get_untracked() {
            self.polling.set_value(true);
            spawn_local(async move {
                self.run(id, "/watch poll".into()).await;
                self.polling.set_value(false);
            });
        }
    }
    async fn run(self, id: String, line: String) {
        let reply = if line == "/voice" && ipc::remote_mode() {
            let seconds = self
                .settings
                .with_untracked(|s| s.as_ref().map_or(120, |v| v.dictation.seconds));
            ipc::record_browser_voice(&id, seconds).await
        } else {
            ipc::workflow(&id, &line).await
        };
        let current = self.active.with_untracked(|s| s.as_ref() == Some(&id));
        let response = match reply {
            Err(error) => {
                if current {
                    if line == "/watch poll" {
                        self.watching.set(None);
                    }
                    self.notice.set(error.message);
                    if line != "/watch poll"
                        && line != "/voice"
                        && self.draft.with_untracked(String::is_empty)
                    {
                        self.draft.set(line);
                    }
                }
                return;
            }
            Ok(reply) => reply,
        };
        if !response.jobs.is_empty() {
            self.refresh.run(());
            for job in response.jobs {
                self.start(job);
            }
        }
        if !current {
            return;
        }
        if let Some(message) = response.message {
            self.copyable.set(response.copy.then(|| message.clone()));
            self.notice.set(message);
        }
        if let Some(enabled) = response.watch {
            self.watching.set(enabled.then(|| id.clone()));
        }
        if let Some(text) = response.draft {
            self.draft.update(|draft| {
                if !draft.is_empty() {
                    draft.push('\n');
                }
                draft.push_str(&text);
            });
        }
        if let Some(prompt) = response.prompt
            && !self.chat.send(Some(id), prompt, Vec::new())
        {
            self.notice
                .set("The goal is saved. Use /goal resume when the conversation is ready.".into());
        }
        if (line.starts_with("/autocompact") || line.starts_with("/batch approve"))
            && let Ok(value) = ipc::settings_get().await
        {
            self.settings.set(Some(value));
        }
    }
    fn start(self, job: ipc::BackgroundJob) {
        let state = self
            .chat
            .in_app_scope(|| RwSignal::new(AssistantState::default()));
        let session = self
            .chat
            .in_app_scope(|| RwSignal::new(Some(job.session.clone())));
        self.jobs.update(|jobs| {
            jobs.push(Job {
                id: job.session.clone(),
                label: job.label,
                state,
                session,
            });
        });
        spawn_local(async move {
            let result = ipc::send_prompt(job.session, job.prompt, Vec::new(), move |frames| {
                let mut finished = false;
                state.try_update(|s| {
                    for (frame, ms) in frames {
                        if let bh_types::ipc::StreamFrame::Batch { events } = &frame {
                            for event in events {
                                session.with_untracked(|id| {
                                    if let Some(id) = id {
                                        self.chat.desktop_request(event, id);
                                    }
                                });
                            }
                        }
                        s.view.apply_at(frame, Some(ms));
                    }
                    finished = s.view.outcome().is_some();
                });
                if finished {
                    self.refresh.run(());
                }
            })
            .await;
            if let Err(error) = result {
                state.try_update(|s| s.view.fail(error));
            }
        });
    }
    fn row(self, job: Job) -> impl IntoView {
        let state = job.state;
        let session = job.session;
        let done = move || state.with(|s| s.view.outcome().is_some());
        let status = move || {
            state.with(|s| match s.view.outcome() {
                Some(CloseReason::Completed { .. }) => {
                    format!("Completed\n{}", s.view.answer_text())
                }
                Some(CloseReason::Cancelled) => "Stopped".to_owned(),
                Some(CloseReason::Failed { error }) => error.message.clone(),
                None => "Working…".into(),
            })
        };
        view! {
            <article>
                <strong>{job.label}</strong>
                <p role="status">{status}</p>
                <For each=move||state.with(|s|s.view.approvals()) key=|card|card.call_id.clone() let:card>
                    {approval_card(state,session,&card)}
                </For>
                {question_section(state,session)}
                <button type="button" class="button button-quiet" on:click=move |_|{
                    if done(){
                        self.jobs.update(|jobs|jobs.retain(|j|j.state!=state));
                        state.dispose();
                        session.dispose();
                    }else if let Some(id)=session.get_untracked(){
                        spawn_local(async move{if let Err(e)=ipc::cancel_turn(id).await{self.notice.set(e.message);}});
                    }
                }>{move||if done(){"Dismiss result"}else{"Stop task"}}</button>
            </article>
        }
    }
    pub(super) fn view(self) -> impl IntoView {
        view! {
            <section aria-label="Conversation commands" class="workflow-panel"
                hidden=move||self.notice.with(String::is_empty)&&self.jobs.with(Vec::is_empty)&&self.watching.get().is_none()>
                <div role="status">{move||self.notice.get()}</div>
                <Show when=move||!self.notice.with(String::is_empty)>
                    <Show when=move||self.copyable.with(|text|text.as_ref()==Some(&self.notice.get()))>
                        <button type="button" class="button" on:click=move |_|crate::components::conversation::copy_text(self.notice.get_untracked())>"Copy summary"</button>
                    </Show>
                    <button type="button" class="button button-quiet" on:click=move |_|self.notice.set(String::new())>"Dismiss message"</button>
                </Show>
                <Show when=move||self.watching.get().is_some()>
                    <button type="button" class="button button-quiet" on:click=move |_|{self.submit("/watch off",false);}>"Stop watching"</button>
                </Show>
                <For each=move||self.jobs.get() key=|job|job.id.clone() let:job>{self.row(job)}</For>
            </section>
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_argument_forks_start_background_jobs() {
        assert_eq!(super::command("/fork"), None);
        assert_eq!(
            super::command("/fork investigate"),
            Some(("fork", "investigate"))
        );
        assert_eq!(super::command("/goalie"), None);
        assert_eq!(super::command("/btw  why?"), Some(("btw", "why?")));
    }
}
