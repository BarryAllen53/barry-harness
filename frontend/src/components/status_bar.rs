use leptos::prelude::*;

use crate::logic::usage::{ContextMeter, Throughput, measure};

use bh_types::ipc::RequestUsage;

#[component]
pub fn StatusBar(
    usage: RwSignal<Option<RequestUsage>>,
    throughput: RwSignal<Option<Throughput>>,
) -> impl IntoView {
    move || {
        let meter = measure(usage.get());
        let throughput = throughput.get();
        let class = meter.as_ref().map_or_else(
            || "status-bar".to_owned(),
            |meter| format!("status-bar pressure-{}", meter.pressure.name()),
        );
        view! {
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
                                title=detail(meter)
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
        }
    }
}

fn detail(meter: &ContextMeter) -> String {
    format!("{} of {}.", meter.tokens_label(), meter.detail())
}
