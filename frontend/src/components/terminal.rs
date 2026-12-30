use bh_types::ipc::{StreamFrame, ToolStream, UiEvent};
use leptos::{ev, html::Div, prelude::*};

const OUTPUT_LIMIT: usize = 64 * 1024;
const HISTORY_LIMIT: usize = 12;

struct Command {
    id: String,
    background: bool,
    script: String,
    output: String,
    clipped: bool,
    status: Option<String>,
}

#[derive(Default)]
pub struct Terminal {
    commands: Vec<Command>,
    selected: usize,
    open: bool,
    manual_only: bool,
    revision: u64,
}

impl Terminal {
    pub fn reset(&mut self) {
        *self = Self {
            manual_only: self.manual_only,
            ..Self::default()
        };
    }

    pub fn take(&mut self) -> Self {
        let empty = Self {
            manual_only: self.manual_only,
            ..Self::default()
        };
        std::mem::replace(self, empty)
    }

    pub fn replace_with(&mut self, kept: Self) {
        let manual_only = self.manual_only;
        *self = kept;
        self.set_manual_only(manual_only);
    }

    pub fn set_manual_only(&mut self, enabled: bool) {
        if enabled && !self.manual_only {
            self.open = false;
        }
        self.manual_only = enabled;
    }

    pub fn receive(signal: RwSignal<Self>, frame: &StreamFrame) {
        if let StreamFrame::Batch { events } = frame {
            for event in events {
                match event {
                    UiEvent::Subagent { frame, .. } => Self::receive(signal, frame),
                    UiEvent::PowerShellStarted { .. }
                    | UiEvent::ToolOutput { .. }
                    | UiEvent::ToolExit { .. }
                    | UiEvent::ToolResult { .. } => {
                        signal.update(|terminal| terminal.apply(event, false));
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn finish_turn(&mut self) {
        for command in &mut self.commands {
            if !command.background && command.status.is_none() {
                command.status = Some("Interrupted".into());
            }
        }
    }

    pub fn apply(&mut self, event: &UiEvent, background: bool) {
        let id = match event {
            UiEvent::PowerShellStarted { call_id, command } => {
                if self.commands.len() >= HISTORY_LIMIT {
                    let index = self
                        .commands
                        .iter()
                        .position(|item| item.status.is_some())
                        .unwrap_or(0);
                    self.commands.remove(index);
                }
                self.selected = self.commands.len();
                if !self.manual_only {
                    self.open = true;
                }
                self.revision = self.revision.wrapping_add(1);
                self.commands.push(Command {
                    id: call_id.clone(),
                    background,
                    script: command.clone(),
                    output: String::new(),
                    clipped: false,
                    status: None,
                });
                return;
            }
            UiEvent::ToolOutput { call_id, .. }
            | UiEvent::ToolExit { call_id, .. }
            | UiEvent::ToolResult { call_id, .. } => call_id,
            _ => return,
        };
        let Some(command) =
            self.commands.iter_mut().rev().find(|item| {
                item.id == *id && item.background == background && item.status.is_none()
            })
        else {
            return;
        };
        match event {
            UiEvent::ToolOutput { text, stream, .. } => {
                if *stream == ToolStream::Stderr
                    && !command.output.is_empty()
                    && !command.output.ends_with('\n')
                {
                    command.output.push('\n');
                }
                command.output.push_str(text);
                if command.output.len() > OUTPUT_LIMIT {
                    let cut = command
                        .output
                        .ceil_char_boundary(command.output.len() - OUTPUT_LIMIT);
                    command.output.drain(..cut);
                    command.clipped = true;
                }
            }
            UiEvent::ToolExit {
                code,
                duration_ms,
                truncated,
                ..
            } => {
                let exit =
                    code.map_or_else(|| "Stopped".to_owned(), |value| format!("Exit {value}"));
                let suffix = if *truncated {
                    " (output truncated)"
                } else {
                    ""
                };
                command.status = Some(format!("{exit} in {duration_ms} ms{suffix}"));
            }
            UiEvent::ToolResult { ok, preview, .. } => {
                command.status = Some(if *ok { "Completed" } else { "Failed" }.into());
                if command.output.is_empty()
                    && let Some(note) = &preview.note
                {
                    command.output = note.chars().take(4096).collect();
                }
            }
            _ => {}
        }
    }

    fn current(&self) -> Option<&Command> {
        self.commands.get(self.selected)
    }

    fn text(&self) -> String {
        self.current().map_or_else(String::new, |command| {
            let notice = if command.clipped {
                "[Earlier output omitted]\n"
            } else {
                ""
            };
            format!("PS> {}\n{notice}{}", command.script, command.output)
        })
    }
}

#[component]
pub fn PowerShellPanel(
    terminal: RwSignal<Terminal>,
    workspace_open: RwSignal<bool>,
) -> impl IntoView {
    let reveal = move || {
        if terminal.with_untracked(|state| state.open)
            && window()
                .inner_width()
                .ok()
                .and_then(|width| width.as_f64())
                .is_some_and(|width| width <= 1000.0)
            && workspace_open.get_untracked()
        {
            workspace_open.set(false);
        }
    };
    let visible_command =
        Memo::new(move |_| terminal.with(|state| state.open.then_some(state.revision)));
    let resize = window_event_listener(ev::resize, move |_| reveal());
    on_cleanup(move || resize.remove());
    Effect::new(move |_| {
        visible_command.track();
        reveal();
    });
    let body = NodeRef::<Div>::new();
    let follow = RwSignal::new(true);
    let expanded = RwSignal::new(false);
    let open = move || terminal.with(|state| state.open);
    let selection =
        Memo::new(move |_| terminal.with(|state| (state.selected, state.commands.len())));
    let status = Memo::new(move |_| {
        terminal.with(|state| state.current().and_then(|command| command.status.clone()))
    });
    Effect::new(move |_| {
        selection.track();
        visible_command.track();
        follow.set(true);
    });
    Effect::new(move |_| {
        terminal.track();
        if open()
            && follow.get()
            && let Some(element) = body.get()
        {
            element.set_scroll_top(element.scroll_height());
        }
    });
    view! {
        <Show when=move || selection.get().1 != 0>
            <section class="ps-panel" class:expanded=move || expanded.get() && open() aria-label="PowerShell">
                <div class="ps-header">
                    <button class="button button-quiet" type="button" aria-expanded=move || open().to_string()
                        on:click=move |_| terminal.update(|state| state.open = !state.open)>
                        {move || if open() { "Hide PowerShell" } else { "Show PowerShell" }}
                    </button>
                    <span class="ps-status" role="status">{move || status.get().unwrap_or_else(|| "Running".into())}</span>
                    <Show when=open>
                        <button class="button button-quiet" type="button" aria-label="Previous command"
                            prop:disabled=move || selection.get().0 == 0
                            on:click=move |_| terminal.update(|state| state.selected = state.selected.saturating_sub(1))>"Previous"</button>
                        <span>{move || {let (index, count) = selection.get(); format!("{} / {count}", index+1)}}</span>
                        <button class="button button-quiet" type="button" aria-label="Next command"
                            prop:disabled=move || selection.get().0 + 1 == selection.get().1
                            on:click=move |_| terminal.update(|state| {if state.selected+1 < state.commands.len(){state.selected+=1;}})>"Next"</button>
                        <button class="button button-quiet" type="button"
                            on:click=move |_| super::conversation::copy_text(terminal.with_untracked(Terminal::text))>"Copy"</button>
                        <button class="button button-quiet" type="button"
                            on:click=move |_| expanded.update(|value| *value = !*value)>
                            {move || if expanded.get() {"Restore"} else {"Expand"}}
                        </button>
                    </Show>
                </div>
                <Show when=open>
                    <div class="ps-output" node_ref=body tabindex="0" role="region" aria-label="PowerShell output"
                        on:scroll=move |_| {
                            if let Some(element) = body.get_untracked() {
                                follow.set(element.scroll_height() - element.scroll_top() - element.client_height() < 24);
                            }
                        }>{move || terminal.with(Terminal::text)}</div>
                </Show>
            </section>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_panel_keeps_output_and_respects_manual_visibility_across_commands() {
        let mut terminal = Terminal::default();
        let start = UiEvent::PowerShellStarted {
            call_id: "run".into(),
            command: "Get-Date".into(),
        };
        terminal.apply(&start, false);
        terminal.set_manual_only(true);
        assert!(!terminal.open);
        terminal.apply(&start, true);
        terminal.apply(
            &UiEvent::ToolOutput {
                call_id: "run".into(),
                stream: ToolStream::Stdout,
                text: "result".into(),
            },
            true,
        );
        assert!(!terminal.open);
        assert!(terminal.text().contains("result"));
        terminal.open = true;
        terminal.set_manual_only(true);
        terminal.apply(&start, false);
        assert!(terminal.open);
        terminal.open = false;
        terminal.apply(&start, false);
        assert!(!terminal.open);
        terminal.reset();
        terminal.apply(&start, false);
        assert!(!terminal.open);
        terminal.set_manual_only(false);
        terminal.apply(&start, false);
        assert!(terminal.open);
    }

    #[test]
    fn commands_open_the_panel_and_background_output_survives_turn_end() {
        let mut terminal = Terminal::default();
        let start = UiEvent::PowerShellStarted {
            call_id: "run".into(),
            command: "Get-Date".into(),
        };
        terminal.apply(&start, false);
        assert!(terminal.open);
        terminal.open = false;
        terminal.apply(&start, true);
        assert!(terminal.open);
        terminal.finish_turn();
        terminal.apply(
            &UiEvent::ToolOutput {
                call_id: "run".into(),
                stream: ToolStream::Stdout,
                text: "day".repeat(OUTPUT_LIMIT),
            },
            true,
        );
        assert!(terminal.current().unwrap().clipped);
        assert!(terminal.current().unwrap().output.len() <= OUTPUT_LIMIT);
        terminal.apply(
            &UiEvent::ToolExit {
                call_id: "run".into(),
                code: Some(0),
                duration_ms: 12,
                truncated: false,
            },
            true,
        );
        assert_eq!(
            terminal.current().unwrap().status.as_deref(),
            Some("Exit 0 in 12 ms")
        );
    }
}
