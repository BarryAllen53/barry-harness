use leptos::prelude::*;

use crate::{
    ipc::{self, SessionSummary, Settings},
    logic::usage::{ContextMeter, Throughput, cost_label, measure},
};

use bh_types::ipc::RequestUsage;

#[component]
pub fn StatusBar(
    codex_revision: RwSignal<u64>,
    usage: RwSignal<Option<RequestUsage>>,
    throughput: RwSignal<Option<Throughput>>,
    settings: RwSignal<Option<Settings>>,
    summary: Signal<Option<SessionSummary>>,
    compacting: Signal<bool>,
    on_compact: Callback<()>,
) -> impl IntoView {
    let details = RwSignal::new(false);
    let live = track_provider_usage(codex_revision, usage, settings);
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
                {move || {
                    usage
                        .get()
                        .and_then(|request| request.totals)
                        .filter(|totals| totals.priced > 0)
                        .map(|totals| view! {
                            <span class="status-cost" title=cost_note(&totals)>
                                <span class="visually-hidden">"Conversation cost "</span>
                                {bh_types::dollars(totals.cost_micros)}
                            </span>
                        })
                }}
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
                <Show when=move || details.get()>{context_facts(usage, settings, summary, live)}</Show>
            </div>
        </div>
    }
}

fn track_provider_usage(
    codex_revision: RwSignal<u64>,
    usage: RwSignal<Option<RequestUsage>>,
    settings: RwSignal<Option<Settings>>,
) -> RwSignal<Option<ipc::ProviderLive>> {
    let live = RwSignal::new(None::<ipc::ProviderLive>);
    let provider =
        Memo::new(move |_| settings.with(|current| current.as_ref().map(|s| s.provider.clone())));
    let tick = RwSignal::new(0_u64);
    let generation = StoredValue::new(0_u64);
    Effect::new(move |_| {
        if provider.get().as_deref() == Some("codex") {
            codex_revision.track();
            if let Ok(timer) = set_interval_with_handle(
                move || tick.update(|value| *value = value.wrapping_add(1)),
                std::time::Duration::from_secs(60),
            ) {
                on_cleanup(move || timer.clear());
            }
        }
        live.set(None);
        tick.update(|value| *value = value.wrapping_add(1));
    });
    Effect::new(move |_| {
        usage.track();
        tick.track();
        let ticket = generation.get_value().wrapping_add(1);
        generation.set_value(ticket);
        let current = provider.get_untracked();
        if !matches!(current.as_deref(), Some("claude_code" | "codex")) {
            return;
        }
        leptos::task::spawn_local(async move {
            let result = if current.as_deref() == Some("codex") {
                ipc::codex_live().await
            } else {
                ipc::claude_live().await
            };
            if generation.try_get_value() == Some(ticket) {
                live.set(result.ok());
            }
        });
    });
    live
}

#[allow(clippy::too_many_lines)]
fn context_facts(
    usage: RwSignal<Option<RequestUsage>>,
    settings: RwSignal<Option<Settings>>,
    summary: Signal<Option<SessionSummary>>,
    live: RwSignal<Option<ipc::ProviderLive>>,
) -> impl IntoView {
    let claude = move || {
        settings
            .get()
            .is_some_and(|settings| settings.provider == "claude_code")
    };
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
                        if claude() {
                            "Claude".to_owned()
                        } else {
                            settings
                                .get()
                                .map_or_else(|| "—".to_owned(), |settings| settings.provider.clone())
                        }
                    }}
                </dd>
            </div>
            <div>
                <dt>"Model"</dt>
                <dd>
                    {move || {
                        let reported = live.get().and_then(|live| live.model).filter(|_| claude());
                        reported
                            .or_else(|| settings.get().map(|settings| settings.model.clone()))
                            .unwrap_or_else(|| "—".to_owned())
                    }}
                </dd>
            </div>
            {move || {
                (claude() || settings.with(|s| s.as_ref().is_some_and(|s| s.provider == "codex")))
                    .then(|| {
                        view! {
                            <div>
                                <dt>"5-hour limit"</dt>
                                <dd>
                                    {move || {
                                        window_label(
                                            live.get().and_then(|live| live.five_hour).as_ref(),
                                            false,
                                        )
                                    }}
                                </dd>
                            </div>
                            <div>
                                <dt>"Weekly limit"</dt>
                                <dd>
                                    {move || {
                                        window_label(
                                            live.get().and_then(|live| live.seven_day).as_ref(),
                                            true,
                                        )
                                    }}
                                </dd>
                            </div>
                        }
                    })
            }}
            <div>
                <dt>"Context limit"</dt>
                <dd>{move || window().map_or_else(|| "Unknown".to_owned(), number)}</dd>
            </div>
            <div>
                <dt>"Latest request tokens"</dt>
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
            {move || usage.get().and_then(|request| request.cache).map(super::status_bar::cache_report)}
            {move || usage.get().and_then(|request| request.totals).map(super::status_bar::session_totals)}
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

pub(super) fn cache_label(tokens: bh_types::Usage) -> String {
    format!(
        "{} / {}",
        number(tokens.cache_read_tokens),
        number(
            tokens
                .cache_write_5m_tokens
                .saturating_add(tokens.cache_write_1h_tokens)
        )
    )
}

pub(super) fn cache_hit(tokens: bh_types::Usage) -> String {
    let total = tokens.total_input();
    if total == 0 {
        return "—".to_owned();
    }
    let percent = tokens.cache_hit_ratio() * 100.0;
    if tokens.cache_read_tokens > 0 && percent < 0.1 {
        return "<0.1%".to_owned();
    }
    if tokens.cache_read_tokens < total && percent > 99.9 {
        return ">99.9%".to_owned();
    }
    let rounded = format!("{percent:.1}");
    format!("{}%", rounded.trim_end_matches(".0"))
}

#[test]
fn cache_hit_distinguishes_partial_hits_from_exact_boundaries() {
    let rate = |read, input| {
        cache_hit(bh_types::Usage {
            cache_read_tokens: read,
            input_tokens: input,
            ..bh_types::Usage::default()
        })
    };
    assert_eq!(rate(0, 0), "—");
    assert_eq!(rate(0, 10), "0%");
    assert_eq!(rate(1, 9999), "<0.1%");
    assert_eq!(rate(1, 2), "33.3%");
    assert_eq!(rate(9999, 1), ">99.9%");
    assert_eq!(rate(10, 0), "100%");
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

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn window_label(window: Option<&ipc::UsageWindow>, with_day: bool) -> String {
    let Some(window) = window else {
        return "Not reported yet".to_owned();
    };
    let left = window.resets_at - (js_sys::Date::now() / 1000.0) as i64;
    let reset = if left <= 0 {
        "resetting now".to_owned()
    } else {
        let (days, hours, minutes) = (left / 86_400, left % 86_400 / 3_600, left % 3_600 / 60);
        let remaining = match (days, hours) {
            (0, 0) => format!("{minutes}m"),
            (0, _) => format!("{hours}h {minutes}m"),
            _ => format!("{days}d {hours}h"),
        };
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(
            window.resets_at as f64 * 1000.0,
        ));
        let day = if with_day {
            let text = date.to_date_string().as_string().unwrap_or_default();
            format!("{} ", text.chars().take(10).collect::<String>())
        } else {
            String::new()
        };
        format!(
            "resets in {remaining} ({day}{:02}:{:02})",
            date.get_hours(),
            date.get_minutes()
        )
    };
    format!("{}% used · {reset}", window.percent)
}

fn detail(meter: &ContextMeter) -> String {
    format!("{}. {}", meter.tokens_label(), meter.detail())
}

fn cost_note(totals: &bh_types::ipc::SessionTotals) -> String {
    let mut note = "Cost of this whole conversation".to_owned();
    if let Some(turn) = totals.turn_micros {
        note.push_str(". Last message: ");
        note.push_str(&bh_types::dollars(turn));
    }
    note.push_str(if totals.reported == totals.priced {
        ". Amounts come from the provider."
    } else if totals.reported > 0 {
        ". Some amounts come from the provider, the others are estimates from its prices."
    } else {
        ". This is an estimate from the prices of this provider."
    });
    if totals.covered > 0 {
        note.push_str(" Requests covered by your Token Pass count as $0.");
    }
    note
}

pub(super) fn session_totals(totals: bh_types::ipc::SessionTotals) -> impl IntoView {
    let usage = totals.usage;
    let written = usage
        .cache_write_5m_tokens
        .saturating_add(usage.cache_write_1h_tokens);
    view! {
        {totals.turn_micros.map(|cost| view! {
            <div>
                <dt>"Cost of the last message"</dt>
                <dd>{bh_types::dollars(cost)}</dd>
            </div>
        })}
        <div>
            <dt>{if totals.reported == totals.priced && totals.priced > 0 {
                "Conversation cost"
            } else {
                "Conversation cost (estimate)"
            }}</dt>
            <dd>{cost_label(totals.cost_micros, totals.priced, totals.requests).unwrap_or_else(|| "Not known, or covered by a plan".to_owned())}</dd>
        </div>
        <div>
            <dt>"Conversation requests"</dt>
            <dd>{number(totals.requests)}</dd>
        </div>
        <div>
            <dt>"Conversation uncached input"</dt>
            <dd>{number(usage.input_tokens)}</dd>
        </div>
        <div>
            <dt>"Conversation cache read"</dt>
            <dd>{number(usage.cache_read_tokens)}</dd>
        </div>
        <div>
            <dt>"Conversation cache write"</dt>
            <dd>{number(written)}</dd>
        </div>
        <div>
            <dt>"Conversation output"</dt>
            <dd>{number(usage.output_tokens)}</dd>
        </div>
        <div>
            <dt>"Conversation cache hit rate"</dt>
            <dd>{cache_hit(usage)}</dd>
        </div>
        {totals
            .partial
            .then(|| {
                view! {
                    <div>
                        <dt>"Conversation totals"</dt>
                        <dd>"Earlier requests are not included"</dd>
                    </div>
                }
            })}
    }
}

pub(super) fn cache_report(report: bh_types::ipc::CacheReport) -> impl IntoView {
    view! {
                <div>
                    <dt>"Prompt comparison"</dt>
                    <dd>{report.prefix}</dd>
                </div>
                <div>
                    <dt>"Reused input this run"</dt>
                    <dd>{format!("{} of {} tokens across {} requests", number(report.reused), number(report.total), number(report.requests))}</dd>
                </div>
                <div>
                    <dt>"Cache writes this run"</dt>
                    <dd>{number(report.writes)}</dd>
                </div>
                {(report.refresh_input>0).then(||view!{
                    <div><dt>"Refresh input"</dt><dd>{number(report.refresh_input)}</dd></div>
                })}
    }
}
