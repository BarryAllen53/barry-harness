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
    let meter = Memo::new(move |_| measure(usage.get()));
    let pressure = move |name: &str| {
        meter
            .get()
            .is_some_and(|meter| meter.pressure.name() == name)
    };
    view! {
        <div class="status-shell">
            <div
                class="status-bar"
                class:pressure-calm=move || pressure("calm")
                class:pressure-notice=move || pressure("notice")
                class:pressure-high=move || pressure("high")
                class:pressure-critical=move || pressure("critical")
            >
                <span
                    class="status-throughput"
                    class:status-idle=move || throughput.get().is_none()
                >
                    {move || {
                        throughput.get().map_or_else(
                            || "— tok/s".to_owned(),
                            super::super::logic::usage::Throughput::label,
                        )
                    }}
                </span>
                <span class="status-context" role="status" aria-live="off" aria-atomic="true">
                    <span class="status-tokens">
                        {move || {
                            meter.get().map_or_else(String::new, |meter| meter.tokens_label())
                        }}
                    </span>
                    <span class="status-percent">
                        {move || {
                            meter
                                .get()
                                .and_then(|meter| meter.percent_label())
                                .unwrap_or_default()
                        }}
                    </span>
                    <span class="visually-hidden">
                        {move || meter.get().map_or_else(String::new, |meter| detail(&meter))}
                    </span>
                </span>
                <div class="status-track" role="presentation" aria-hidden="true">
                    <div
                        class="status-fill"
                        style=move || {
                            format!(
                                "width: {}%",
                                meter.get().and_then(|meter| meter.percent).unwrap_or(0),
                            )
                        }
                    ></div>
                </div>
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
                <Show when=move || details.get()>{context_facts(usage, settings, summary)}</Show>
            </div>
        </div>
    }
}

#[allow(clippy::too_many_lines)]
fn context_facts(
    usage: RwSignal<Option<RequestUsage>>,
    settings: RwSignal<Option<Settings>>,
    summary: Signal<Option<SessionSummary>>,
) -> impl IntoView {
    let tokens = move || usage.get().and_then(|request| request.usage);
    let window = move || {
        usage
            .get()
            .and_then(|request| request.context)
            .and_then(|context| context.tokens)
            .map(u64::from)
    };
    let total_tokens =
        move || tokens().map(|tokens| tokens.total_input().saturating_add(tokens.output_tokens));
    let percent = move || match (total_tokens(), window()) {
        (Some(total), Some(window)) if window > 0 => Some(total.saturating_mul(100) / window),
        _ => None,
    };
    view! {
        <dl class="status-facts">
            <div>
                <dt>"Messages"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| {
                                number(summary.message_count as u64)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Provider"</dt>
                <dd>
                    {move || {
                        settings
                            .get()
                            .map_or_else(|| "—".to_owned(), |settings| settings.provider.clone())
                    }}
                </dd>
            </div>
            <div>
                <dt>"Model"</dt>
                <dd>
                    {move || {
                        settings
                            .get()
                            .map_or_else(|| "—".to_owned(), |settings| settings.model.clone())
                    }}
                </dd>
            </div>
            <div>
                <dt>"Context limit"</dt>
                <dd>{move || window().map_or_else(|| "Unknown".to_owned(), number)}</dd>
            </div>
            <div>
                <dt>"Total tokens"</dt>
                <dd>{move || total_tokens().map_or_else(|| "—".to_owned(), number)}</dd>
            </div>
            <div>
                <dt>"Usage"</dt>
                <dd>
                    {move || {
                        percent()
                            .map_or_else(|| "—".to_owned(), |percent| format!("{percent}%"))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Input tokens"</dt>
                <dd>
                    {move || {
                        tokens()
                            .map_or_else(|| "—".to_owned(), |tokens| number(tokens.total_input()))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Output tokens"</dt>
                <dd>
                    {move || {
                        tokens()
                            .map_or_else(|| "—".to_owned(), |tokens| number(tokens.output_tokens))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Reasoning tokens"</dt>
                <dd>
                    {move || {
                        tokens()
                            .map_or_else(|| "—".to_owned(), |tokens| {
                                number(tokens.reasoning_tokens)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Cache tokens (read/write)"</dt>
                <dd>{move || tokens().map_or_else(|| "—".to_owned(), cache_label)}</dd>
            </div>
            <div>
                <dt>"Cache hit rate"</dt>
                <dd>{move || tokens().map_or_else(|| "—".to_owned(), cache_hit)}</dd>
            </div>
            <div>
                <dt>"User messages"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| {
                                number(summary.user_messages as u64)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Assistant messages"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| {
                                number(summary.assistant_messages as u64)
                            })
                    }}
                </dd>
            </div>
            <div>
                <dt>"Session created"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| timestamp(summary.created_at))
                    }}
                </dd>
            </div>
            <div>
                <dt>"Last activity"</dt>
                <dd>
                    {move || {
                        summary
                            .get()
                            .map_or_else(|| "—".to_owned(), |summary| timestamp(summary.updated_at))
                    }}
                </dd>
            </div>
        </dl>
    }
}

fn cache_label(tokens: bh_types::Usage) -> String {
    format!(
        "{} / {} · {:.0}% hit",
        number(tokens.cache_read_tokens),
        number(
            tokens
                .cache_write_5m_tokens
                .saturating_add(tokens.cache_write_1h_tokens)
        ),
        tokens.cache_hit_ratio() * 100.0
    )
}

fn cache_hit(tokens: bh_types::Usage) -> String {
    if tokens.total_input() == 0 {
        return "—".to_owned();
    }
    format!("{:.0}%", tokens.cache_hit_ratio() * 100.0)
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
