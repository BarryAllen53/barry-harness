use leptos::{prelude::*, task::spawn_local};

use crate::{
    components::{catalog::Catalog, conversation::copy_text, overlay::Overlay},
    ipc::{self, Comparison},
    logic::{clock::duration_label, markdown, usage::compact},
};

fn facts(result: &Comparison) -> String {
    let mut facts = vec![duration_label(result.elapsed_ms / 1_000)];
    if result.input_tokens + result.output_tokens > 0 {
        facts.push(format!(
            "{} tokens in, {} out",
            compact(result.input_tokens),
            compact(result.output_tokens)
        ));
    }
    if let Some(cost) = result.cost_micros {
        facts.push(bh_types::dollars(cost));
    }
    facts.join(" \u{b7} ")
}

fn column(result: Comparison, pick: Callback<(String, String)>) -> impl IntoView {
    let about = facts(&result);
    let target = result
        .model
        .split_once('/')
        .map(|(provider, model)| (provider.to_owned(), model.to_owned()));
    view! {
        <article class="compare-answer">
            <h3>{result.model}</h3>
            <p class="settings-note">{about}</p>
            {result.error.map(|error| view! { <p class="composer-error" role="alert">{error}</p> })}
            {result.text.map(|text| {
                let copy = text.clone();
                view! {
                    <div class="compare-text">{markdown::view(Memo::new(move |_| text.clone()))}</div>
                    <div class="message-actions">
                        <button type="button" class="button button-quiet" on:click=move |_| copy_text(copy.clone())>"Copy answer"</button>
                        {target.map(|target| view! {
                            <button type="button" class="button" on:click=move |_| pick.run(target.clone())>"Use this model"</button>
                        })}
                    </div>
                }
            })}
        </article>
    }
}

fn picker(label: &'static str, catalog: Catalog, chosen: RwSignal<String>) -> impl IntoView {
    view! {
        <label class="field">
            <span>{label}</span>
            <select on:change=move |event| chosen.set(event_target_value(&event))>
                <option value="" selected=move || chosen.with(String::is_empty)>"Choose a model"</option>
                {move || catalog
                    .models
                    .get()
                    .into_iter()
                    .map(|model| {
                        let value = format!("{}/{}", model.provider, model.id);
                        let shown = value.clone();
                        let selected = value.clone();
                        view! { <option value=value selected=move || chosen.with(|chosen| *chosen == selected)>{shown}</option> }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}

#[component]
pub fn CompareOverlay(
    open: RwSignal<bool>,
    session: RwSignal<Option<String>>,
    settings: RwSignal<Option<ipc::Settings>>,
    catalog: Catalog,
    question: Callback<(), String>,
    on_pick: Callback<(String, String)>,
) -> impl IntoView {
    let left = RwSignal::new(String::new());
    let right = RwSignal::new(String::new());
    let prompt = RwSignal::new(String::new());
    let results = RwSignal::new(Vec::<Comparison>::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let request = StoredValue::new(0_u64);
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        if left.with_untracked(String::is_empty) {
            settings.with_untracked(|settings| {
                if let Some(settings) = settings {
                    left.set(format!("{}/{}", settings.provider, settings.model));
                }
            });
        }
        if prompt.with_untracked(|prompt| prompt.trim().is_empty()) {
            prompt.set(question.run(()));
        }
    });
    Effect::new(move |_| {
        session.track();
        request.update_value(|request| *request += 1);
        busy.set(false);
        results.set(Vec::new());
        error.set(None);
        prompt.set(String::new());
        open.set(false);
    });
    let ask = move |_| {
        let Some(session) = session.get_untracked() else {
            error.set(Some("Open a conversation first.".to_owned()));
            return;
        };
        request.update_value(|request| *request += 1);
        let current = request.get_value();
        let models = [left.get_untracked(), right.get_untracked()];
        let text = prompt.get_untracked();
        busy.set(true);
        error.set(None);
        results.set(Vec::new());
        spawn_local(async move {
            let answered = ipc::compare_models(&session, &text, &models).await;
            if request.try_get_value() != Some(current) {
                return;
            }
            busy.set(false);
            match answered {
                Ok(answered) => results.set(answered),
                Err(problem) => error.set(Some(problem.message)),
            }
        });
    };
    let pick = Callback::new(move |target: (String, String)| {
        on_pick.run(target);
        open.set(false);
    });
    view! {
        <Overlay open=open label="Compare two models" class="compare">
            <div class="compare-pickers">
                {picker("First model", catalog, left)}
                {picker("Second model", catalog, right)}
            </div>
            <label class="field">
                <span>"What to ask"</span>
                <textarea rows="4" prop:value=move || prompt.get() on:input=move |event| prompt.set(event_target_value(&event))></textarea>
            </label>
            <p class="settings-note">
                "Both models read this conversation and answer without tools. Nothing is added to the conversation, and both answers count toward your spending."
            </p>
            <button type="button" class="button button-primary" disabled=move || busy.get() on:click=ask>
                {move || if busy.get() { "Waiting for both\u{2026}" } else { "Ask both" }}
            </button>
            {move || error.get().map(|message| view! { <p class="composer-error" role="alert">{message}</p> })}
            <div class="compare-answers">
                {move || results.get().into_iter().map(|result| column(result, pick)).collect_view()}
            </div>
        </Overlay>
    }
}
