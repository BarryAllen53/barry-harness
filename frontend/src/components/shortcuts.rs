use leptos::prelude::*;

use crate::{components::overlay::Overlay, logic::shortcuts::REFERENCE};

#[component]
pub fn ShortcutsOverlay(open: RwSignal<bool>) -> impl IntoView {
    view! {
        <Overlay open=open label="Keyboard shortcuts">
            {REFERENCE
                .into_iter()
                .map(|(group, rows)| {
                    view! {
                        <section class="shortcut-group">
                            <h3>{group}</h3>
                            <dl>
                                {rows
                                    .iter()
                                    .map(|(keys, what)| {
                                        view! {
                                            <div>
                                                <dt><kbd>{*keys}</kbd></dt>
                                                <dd>{*what}</dd>
                                            </div>
                                        }
                                    })
                                    .collect_view()}
                            </dl>
                        </section>
                    }
                })
                .collect_view()}
        </Overlay>
    }
}
