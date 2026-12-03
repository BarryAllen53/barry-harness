use leptos::prelude::*;

use crate::{
    ipc::{SessionSummary, Settings},
    logic::usage::{ContextMeter, Throughput, measure},
};

use bh_types::ipc::RequestUsage;

#[component]
pub fn StatusBar(
    usage: RwSignal<Option<RequestUsage>>,
    throughput: RwSignal<Option<Throughput>>,
    settings: RwSignal<Option<Settings>>,
    summary: Signal<Option<SessionSummary>>,
    compacting: Signal<bool>,
    on_compact: Callback<()>,
) -> impl IntoView {
    let details = RwSignal::new(true);
    move || {
        let meter = measure(usage.get());
        let throughput = throughput.get();
        let class = meter.as_ref().map_or_else(
            || "status-bar".to_owned(),
            |meter| format!("status-bar pressure-{}", meter.pressure.name()),
        );
        view! {
            <div class="status-shell">
                <div class=class>
                    {throughput
                        .map_or_else(
                            || {
                                view! {
                                    <span class="status-throughput status-idle">
                                        {"— tok/s".to_owned()}
                                    </span>
                                }
                            },
                            |throughput| {
                                view! {
                                    <span class="status-throughput">
                                        {throughput.label()}
                                    </span>
                                }
                            },
                        )}
                    {meter
                        .as_ref()
                        .map(|meter| {
                            view! {
                                <span
                                    class="status-context"
                                    role="status"
                                    aria-live="polite"
                                    aria-atomic="true"
                                >
                                    <span class="status-tokens">{meter.tokens_label()}</span>
                                    {meter
                                        .percent_label()
                                        .map(|label| {
                                            view! { <span class="status-percent">{label}</span> }
                                        })}
                                    <span class="visually-hidden">{detail(meter)}</span>
                                </span>
                            }
                        })}
                    {meter
                        .as_ref()
                        .map(|meter| {
                            view! {
                                <div class="status-track" role="presentation" aria-hidden="true">
                                    <div
                                        class="status-fill"
                                        style=format!("width: {}%", meter.percent.unwrap_or(0))
                                    ></div>
                                </div>
                            }
                        })}
                </div>
                <div class="status-details">
                    <button
                        type="button"
                        class="status-details-toggle"
                        aria-expanded=move || details.get().to_string()
                        on:click=move |_| details.update(|open| *open = !*open)
                    >
                        {move || {
                            if details.get() {
                                "Hide context details"
                            } else {
                                "Context details"
                            }
                        }}
                    </button>
                    <button
                        type="button"
                        class="button button-quiet status-compact"
                        prop:disabled=move || compacting.get()
                        title="Summarize older messages so the next request uses less context"
                        on:click=move |_| on_compact.run(())
                    >
                        {move || if compacting.get() { "Compacting…" } else { "Compact context" }}
                    </button>
                    {move || {
                        details
                            .get()
                            .then(|| {
                                context_facts(
                                    usage.get().as_ref(),
                                    settings.get().as_ref(),
                                    summary.get().as_ref(),
                                )
                            })
                    }}
                </div>
            </div>
        }
    }
}

fn context_facts(
    usage: Option<&RequestUsage>,
    settings: Option<&Settings>,
    summary: Option<&SessionSummary>,
) -> AnyView {
    let tokens = usage.and_then(|request| request.usage);
    let window = usage
        .and_then(|request| request.context)
        .and_then(|context| context.tokens)
        .map(u64::from);
    let total_tokens =
        tokens.map(|tokens| tokens.total_input().saturating_add(tokens.output_tokens));
    let percent = match (total_tokens, window) {
        (Some(total), Some(window)) if window > 0 => Some(total.saturating_mul(100) / window),
        _ => None,
    };
    let provider = settings.map_or_else(|| "—".to_owned(), |settings| settings.provider.clone());
    let model = settings.map_or_else(|| "—".to_owned(), |settings| settings.model.clone());
    let input = tokens.map_or_else(|| "—".to_owned(), |tokens| number(tokens.input_tokens));
    let output = tokens.map_or_else(|| "—".to_owned(), |tokens| number(tokens.output_tokens));
    let reasoning = tokens.map_or_else(|| "—".to_owned(), |tokens| number(tokens.reasoning_tokens));
    let cache = tokens.map_or_else(
        || "—".to_owned(),
        |tokens| {
            format!(
                "{} / {}",
                number(tokens.cache_read_tokens),
                number(
                    tokens
                        .cache_write_5m_tokens
                        .saturating_add(tokens.cache_write_1h_tokens)
                )
            )
        },
    );
    let messages = summary.map_or_else(
        || "—".to_owned(),
        |summary| number(summary.message_count as u64),
    );
    let user_messages = summary.map_or_else(
        || "—".to_owned(),
        |summary| number(summary.user_messages as u64),
    );
    let assistant_messages = summary.map_or_else(
        || "—".to_owned(),
        |summary| number(summary.assistant_messages as u64),
    );
    let created = summary.map_or_else(|| "—".to_owned(), |summary| timestamp(summary.created_at));
    let updated = summary.map_or_else(|| "—".to_owned(), |summary| timestamp(summary.updated_at));
    view! {
        <dl class="status-facts">
            <div><dt>"Messages"</dt><dd>{messages}</dd></div>
            <div><dt>"Provider"</dt><dd>{provider}</dd></div>
            <div><dt>"Model"</dt><dd>{model}</dd></div>
            <div><dt>"Context limit"</dt><dd>{window.map_or_else(|| "Unknown".to_owned(), number)}</dd></div>
            <div><dt>"Total tokens"</dt><dd>{total_tokens.map_or_else(|| "—".to_owned(), number)}</dd></div>
            <div><dt>"Usage"</dt><dd>{percent.map_or_else(|| "—".to_owned(), |percent| format!("{percent}%"))}</dd></div>
            <div><dt>"Input tokens"</dt><dd>{input}</dd></div>
            <div><dt>"Output tokens"</dt><dd>{output}</dd></div>
            <div><dt>"Reasoning tokens"</dt><dd>{reasoning}</dd></div>
            <div><dt>"Cache tokens (read/write)"</dt><dd>{cache}</dd></div>
            <div><dt>"User messages"</dt><dd>{user_messages}</dd></div>
            <div><dt>"Assistant messages"</dt><dd>{assistant_messages}</dd></div>
            <div><dt>"Session created"</dt><dd>{created}</dd></div>
            <div><dt>"Last activity"</dt><dd>{updated}</dd></div>
        </dl>
    }
    .into_any()
}

fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out.chars().rev().collect()
}

fn timestamp(seconds: i64) -> String {
    if seconds <= 0 {
        return "—".to_owned();
    }
    let seconds = u32::try_from(seconds).unwrap_or(u32::MAX);
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(
        f64::from(seconds) * 1000.0,
    ));
    format!(
        "{} {}",
        date.to_date_string().as_string().unwrap_or_default(),
        date.to_time_string().as_string().unwrap_or_default()
    )
}

fn detail(meter: &ContextMeter) -> String {
    format!("{} of {}.", meter.tokens_label(), meter.detail())
}
