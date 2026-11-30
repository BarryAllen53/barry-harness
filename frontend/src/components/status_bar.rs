use leptos::prelude::*;

use crate::logic::usage::{ContextMeter, measure};

use bh_types::ipc::RequestUsage;

#[component]
pub fn StatusBar(usage: RwSignal<Option<RequestUsage>>) -> impl IntoView {
    move || {
        measure(usage.get()).map(|meter| {
            let class = format!("status-bar pressure-{}", meter.pressure.name());
            view! {
                <div class=class role="status" aria-live="polite">
                    <span class="status-tokens">{meter.tokens_label()}</span>
                    {meter
                        .percent_label()
                        .map(|label| view! { <span class="status-percent">{label}</span> })}
                    <span class="visually-hidden">{detail(&meter)}</span>
                    <div
                        class="status-track"
                        role="presentation"
                        aria-hidden="true"
                    >
                        <div
                            class="status-fill"
                            style=format!("width: {}%", meter.percent.unwrap_or(0))
                        ></div>
                    </div>
                </div>
            }
        })
    }
}

fn detail(meter: &ContextMeter) -> String {
    format!("{} of {}.", meter.tokens_label(), meter.detail())
}
