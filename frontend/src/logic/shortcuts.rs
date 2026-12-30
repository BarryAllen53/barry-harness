#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    NewSession,
    Settings,
    StopGenerating,
    Skills,
    Subagents,
    SessionRail,
    Palette,
    Reference,
    Find,
    Focus,
    PreviousSession,
    NextSession,
    PreviousMessage,
    NextMessage,
}

type Group = (&'static str, &'static [(&'static str, &'static str)]);

pub const REFERENCE: [Group; 4] = [
    (
        "Everywhere",
        &[
            ("Ctrl+Shift+P", "Open the command palette"),
            ("F1 or Ctrl+/", "Show this list"),
            ("Ctrl+,", "Open or close settings"),
            ("Ctrl+K", "Open skills"),
            ("Ctrl+Shift+A", "Show running agents"),
        ],
    ),
    (
        "Conversations",
        &[
            ("Ctrl+N", "Start a new conversation"),
            ("Ctrl+B", "Show or hide the conversation list"),
            ("Ctrl+Page Up", "Go to the conversation above"),
            ("Ctrl+Page Down", "Go to the conversation below"),
        ],
    ),
    (
        "Reading",
        &[
            ("Ctrl+F", "Find in this conversation"),
            ("Alt+Up", "Go to your previous message"),
            ("Alt+Down", "Go to your next message"),
            ("Ctrl+Shift+F", "Turn focus mode on or off"),
        ],
    ),
    (
        "Writing",
        &[
            ("Enter", "Send, or queue while Barry works"),
            ("Shift+Enter", "New line"),
            ("Up, in an empty box", "Bring back an earlier message"),
            ("/", "Choose a command"),
            ("@", "Mention a project file"),
            ("Ctrl+.", "Stop the response"),
        ],
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifiers {
    Bare,
    Ctrl,
    CtrlShift,
    Alt,
    Other,
}

impl Modifiers {
    pub fn from_flags(ctrl: bool, shift: bool, alt: bool) -> Self {
        match (ctrl, shift, alt) {
            (false, false, false) => Self::Bare,
            (true, false, false) => Self::Ctrl,
            (true, true, false) => Self::CtrlShift,
            (false, false, true) => Self::Alt,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Chord<'a> {
    pub code: &'a str,
    pub key: &'a str,
    pub modifiers: Modifiers,
    pub composing: bool,
}

impl Shortcut {
    pub fn resolve(chord: Chord<'_>) -> Option<Self> {
        if chord.composing {
            return None;
        }
        match (chord.modifiers, chord.code, chord.key) {
            (Modifiers::Ctrl, "KeyN", _) => Some(Self::NewSession),
            (Modifiers::Ctrl, "KeyK", _) => Some(Self::Skills),
            (Modifiers::Ctrl, "KeyB", _) => Some(Self::SessionRail),
            (Modifiers::CtrlShift, "KeyA", _) => Some(Self::Subagents),
            (Modifiers::CtrlShift, "KeyP", _) => Some(Self::Palette),
            (Modifiers::CtrlShift, "KeyF", _) => Some(Self::Focus),
            (Modifiers::Ctrl, "KeyF", _) => Some(Self::Find),
            (Modifiers::Bare, "F1", _) | (Modifiers::Ctrl | Modifiers::CtrlShift, _, "/") => {
                Some(Self::Reference)
            }
            (Modifiers::Ctrl, "PageUp", _) => Some(Self::PreviousSession),
            (Modifiers::Ctrl, "PageDown", _) => Some(Self::NextSession),
            (Modifiers::Alt, "ArrowUp", _) => Some(Self::PreviousMessage),
            (Modifiers::Alt, "ArrowDown", _) => Some(Self::NextMessage),
            (Modifiers::Ctrl, _, ",") => Some(Self::Settings),
            (Modifiers::Ctrl, _, ".") => Some(Self::StopGenerating),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Chord, Modifiers, Shortcut};

    fn chord(code: &'static str, key: &'static str, modifiers: Modifiers) -> Chord<'static> {
        Chord {
            code,
            key,
            modifiers,
            composing: false,
        }
    }

    fn ctrl(code: &'static str, key: &'static str) -> Chord<'static> {
        chord(code, key, Modifiers::Ctrl)
    }

    #[test]
    fn letters_resolve_by_physical_code_whatever_the_layout_types() {
        assert_eq!(
            Shortcut::resolve(ctrl("KeyK", "\u{131}")),
            Some(Shortcut::Skills)
        );
        assert_eq!(
            Shortcut::resolve(ctrl("KeyB", "b")),
            Some(Shortcut::SessionRail)
        );
        assert_eq!(
            Shortcut::resolve(ctrl("KeyN", "n")),
            Some(Shortcut::NewSession)
        );
    }

    #[test]
    fn punctuation_resolves_by_the_typed_key() {
        assert_eq!(
            Shortcut::resolve(ctrl("Slash", ".")),
            Some(Shortcut::StopGenerating)
        );
        assert_eq!(
            Shortcut::resolve(ctrl("Comma", ",")),
            Some(Shortcut::Settings)
        );
        assert_eq!(Shortcut::resolve(ctrl("Comma", "\u{f6}")), None);
    }

    #[test]
    fn subagents_need_shift_and_the_other_letters_refuse_it() {
        assert_eq!(Shortcut::resolve(ctrl("KeyA", "a")), None);
        assert_eq!(
            Shortcut::resolve(chord("KeyA", "A", Modifiers::CtrlShift)),
            Some(Shortcut::Subagents)
        );
        assert_eq!(
            Shortcut::resolve(chord("KeyK", "K", Modifiers::CtrlShift)),
            None
        );
    }

    #[test]
    fn plain_keys_and_ctrl_alt_never_resolve() {
        let bare = Modifiers::from_flags(false, false, false);
        let ctrl_alt = Modifiers::from_flags(true, false, true);
        assert_eq!(bare, Modifiers::Bare);
        assert_eq!(Shortcut::resolve(chord("KeyK", "k", bare)), None);
        assert_eq!(Shortcut::resolve(chord("KeyB", "b", ctrl_alt)), None);
    }

    #[test]
    fn help_opens_on_layouts_that_need_shift_for_the_slash() {
        for modifiers in [Modifiers::Ctrl, Modifiers::CtrlShift] {
            assert_eq!(
                Shortcut::resolve(chord("Digit7", "/", modifiers)),
                Some(Shortcut::Reference)
            );
        }
        assert_eq!(
            Shortcut::resolve(chord("Slash", "/", Modifiers::Bare)),
            None
        );
        assert_eq!(
            Shortcut::resolve(chord("F1", "F1", Modifiers::Bare)),
            Some(Shortcut::Reference)
        );
    }

    #[test]
    fn alt_arrows_move_between_messages_and_other_alt_keys_do_nothing() {
        let alt = Modifiers::from_flags(false, false, true);
        assert_eq!(
            Shortcut::resolve(chord("ArrowUp", "ArrowUp", alt)),
            Some(Shortcut::PreviousMessage)
        );
        assert_eq!(Shortcut::resolve(chord("KeyF", "f", alt)), None);
    }

    #[test]
    fn composition_blocks_every_shortcut() {
        let mut composing = ctrl("KeyK", "k");
        composing.composing = true;
        assert_eq!(Shortcut::resolve(composing), None);
    }
}
