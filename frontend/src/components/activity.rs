use leptos::{prelude::*, task::spawn_local};

use crate::{
    components::{conversation::offset_minutes, overlay::Overlay},
    ipc::{self, ActiveDay, Activity, ConversationCost, Tally, WeekSpend},
    logic::{
        clock::{Day, duration_label},
        usage::{compact, cost_label},
    },
    router::{Route, navigate},
};

fn secs(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn tally(title: &'static str, tally: Tally, with_conversations: bool) -> AnyView {
    let mut rows = Vec::new();
    if with_conversations {
        rows.push(("Conversations", tally.conversations.to_string()));
    }
    rows.extend([
        ("Your messages", tally.messages.to_string()),
        ("Answers", tally.answers.to_string()),
        ("Tool calls", tally.tool_calls.to_string()),
        ("Working time", duration_label(secs(tally.working_secs))),
        ("Requests to the model", tally.requests.to_string()),
        (
            "Tokens in",
            format!(
                "{} ({} from cache)",
                compact(tally.input_tokens),
                compact(tally.cached_tokens)
            ),
        ),
        ("Tokens out", compact(tally.output_tokens)),
    ]);
    if let Some(cost) = cost_label(tally.cost_micros, tally.priced, tally.requests) {
        rows.push(("Cost", cost));
    }
    view! {
        <section class="activity-section">
            <h3>{title}</h3>
            <dl class="activity-facts">
                {rows
                    .into_iter()
                    .map(|(name, value)| view! { <div><dt>{name}</dt><dd>{value}</dd></div> })
                    .collect_view()}
            </dl>
        </section>
    }
    .into_any()
}

fn days(days: &[ActiveDay]) -> AnyView {
    let most = days
        .iter()
        .map(|day| day.messages)
        .max()
        .unwrap_or(0)
        .max(1);
    view! {
        <section class="activity-section">
            <h3>"Messages in the last 14 days"</h3>
            <ol class="activity-days">
                {days
                    .iter()
                    .map(|day| {
                        let date = Day::from_number(day.day);
                        let label = format!(
                            "{}: {} messages, {} of work",
                            date.label(),
                            day.messages,
                            duration_label(secs(day.working_secs)),
                        );
                        let spoken = label.clone();
                        view! {
                            <li title=label>
                                <span class="visually-hidden">{spoken}</span>
                                <span class="activity-count" aria-hidden="true">{day.messages}</span>
                                <span
                                    class="activity-bar"
                                    aria-hidden="true"
                                    style:block-size=format!("{}%", day.messages * 100 / most)
                                ></span>
                                <span class="activity-date" aria-hidden="true">{date.date}</span>
                            </li>
                        }
                    })
                    .collect_view()}
            </ol>
        </section>
    }
    .into_any()
}

fn weekly_change(weeks: &[WeekSpend]) -> Option<String> {
    let [.., before, now] = weeks else {
        return None;
    };
    let spent = bh_types::dollars(now.cost_micros);
    if before.cost_micros == 0 {
        return Some(format!("This week: {spent}. Last week: nothing counted."));
    }
    let last = bh_types::dollars(before.cost_micros);
    Some(format!("This week: {spent}. Last week: {last}."))
}

fn spending(
    weeks: &[WeekSpend],
    costly: Vec<ConversationCost>,
    open: RwSignal<bool>,
    route: RwSignal<Route>,
) -> Option<AnyView> {
    let most = weeks.iter().map(|week| week.cost_micros).max().unwrap_or(0);
    if most == 0 && costly.is_empty() {
        return None;
    }
    let bars = (most > 0).then(|| {
        view! {
            <p>{weekly_change(weeks)}</p>
            <ol class="activity-days activity-weeks">
                {weeks
                    .iter()
                    .map(|week| {
                        let date = Day::from_number(week.monday);
                        let cost = bh_types::dollars(week.cost_micros);
                        let label = format!("Week of {}: {cost}", date.label());
                        let spoken = label.clone();
                        view! {
                            <li title=label>
                                <span class="visually-hidden">{spoken}</span>
                                <span class="activity-count" aria-hidden="true">{cost}</span>
                                <span
                                    class="activity-bar"
                                    aria-hidden="true"
                                    style:block-size=format!("{}%", week.cost_micros.saturating_mul(100) / most)
                                ></span>
                                <span class="activity-date" aria-hidden="true">{date.label()}</span>
                            </li>
                        }
                    })
                    .collect_view()}
            </ol>
        }
    });
    Some(
        view! {
            <section class="activity-section">
                <h3>"Spending by week"</h3>
                {bars}
                {(!costly.is_empty()).then(|| view! {
                    <h4>"Conversations that cost the most"</h4>
                    <ol class="activity-top">
                        {costly
                            .into_iter()
                            .map(|entry| {
                                let id = entry.id;
                                view! {
                                    <li>
                                        <button
                                            type="button"
                                            class="button button-quiet"
                                            on:click=move |_| {
                                                open.set(false);
                                                navigate(route, Route::Conversation(id.clone()));
                                            }
                                        >
                                            {entry.title}
                                        </button>
                                        <span>{bh_types::dollars(entry.cost_micros)}</span>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ol>
                })}
            </section>
        }
        .into_any(),
    )
}

fn report_view(report: Activity, open: RwSignal<bool>, route: RwSignal<Route>) -> AnyView {
    let Activity {
        all,
        current,
        last_day_micros,
        weeks,
        costly,
        days: active,
        top,
        tools,
        unused_tools,
    } = report;
    view! {
        {current.map(|current| tally("This conversation", current, false))}
        {tally("All conversations", all, true)}
        {(last_day_micros > 0).then(|| view! {
            <p class="settings-note">
                {format!("Estimated spending in the last 24 hours: {}.", bh_types::dollars(last_day_micros))}
            </p>
        })}
        {spending(&weeks, costly, open, route)}
        {days(&active)}
        {(!top.is_empty())
            .then(|| {
                view! {
                    <section class="activity-section">
                        <h3>"Conversations that used the most tokens"</h3>
                        <ol class="activity-top">
                            {top
                                .into_iter()
                                .map(|entry| {
                                    let id = entry.id;
                                    view! {
                                        <li>
                                            <button
                                                type="button"
                                                class="button button-quiet"
                                                on:click=move |_| {
                                                    open.set(false);
                                                    navigate(route, Route::Conversation(id.clone()));
                                                }
                                            >
                                                {entry.title}
                                            </button>
                                            <span>{compact(entry.tokens)}</span>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ol>
                    </section>
                }
            })}
        {(!tools.is_empty())
            .then(|| {
                view! {
                    <section class="activity-section">
                        <h3>"Most used tools"</h3>
                        <ol class="activity-top">
                            {tools
                                .into_iter()
                                .map(|tool| {
                                    let count = if tool.failed == 0 {
                                        tool.count.to_string()
                                    } else {
                                        format!("{} ({} failed)", tool.count, tool.failed)
                                    };
                                    view! { <li><code>{tool.name}</code><span>{count}</span></li> }
                                })
                                .collect_view()}
                        </ol>
                    </section>
                }
            })}
        {(!unused_tools.is_empty())
            .then(|| {
                view! {
                    <details class="activity-section">
                        <summary>{format!("Tools never used yet ({})", unused_tools.len())}</summary>
                        <p class="settings-note">{unused_tools.join(", ")}</p>
                    </details>
                }
            })}
        <p class="settings-note">
            "Working time is known for messages sent since this feature was added. Token totals come from what each provider reported. Costs come from the provider when it reports them, otherwise from its prices. They leave out plans, image and video generation."
        </p>
    }
    .into_any()
}

#[component]
pub fn ActivityOverlay(
    open: RwSignal<bool>,
    session: RwSignal<Option<String>>,
    route: RwSignal<Route>,
) -> impl IntoView {
    let report = RwSignal::new(None::<Result<Activity, String>>);
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        report.set(None);
        let session = session.get_untracked();
        spawn_local(async move {
            let loaded = ipc::activity_report(session.as_deref(), offset_minutes()).await;
            report.set(Some(loaded.map_err(|error| error.message)));
        });
    });
    view! {
        <Overlay open=open label="Statistics">
            {move || match report.get() {
                None => view! { <p role="status">"Counting\u{2026}"</p> }.into_any(),
                Some(Err(message)) => view! { <p class="composer-error" role="alert">{message}</p> }.into_any(),
                Some(Ok(report)) => report_view(report, open, route),
            }}
        </Overlay>
    }
}
