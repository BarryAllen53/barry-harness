#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    NewSession,
    Settings,
    StopGenerating,
    Skills,
    Subagents,
    SessionRail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifiers {
    Bare,
    Ctrl,
    CtrlShift,
    Other,
}

impl Modifiers {
    pub fn from_flags(ctrl: bool, shift: bool, alt_or_meta: bool) -> Self {
        match (ctrl, shift, alt_or_meta) {
            (false, false, false) => Self::Bare,
            (true, false, false) => Self::Ctrl,
            (true, true, false) => Self::CtrlShift,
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
            (Modifiers::Ctrl, _, ",") => Some(Self::Settings),
            (Modifiers::Ctrl, _, ".") => Some(Self::StopGenerating),
            _ => None,
        }
    }

    pub fn handled_by_menu(self) -> bool {
        matches!(self, Self::NewSession | Self::Settings)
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
    fn composition_blocks_every_shortcut() {
        let mut composing = ctrl("KeyK", "k");
        composing.composing = true;
        assert_eq!(Shortcut::resolve(composing), None);
    }

    #[test]
    fn only_new_session_and_settings_come_from_the_menu() {
        assert!(Shortcut::NewSession.handled_by_menu());
        assert!(Shortcut::Settings.handled_by_menu());
        assert!(!Shortcut::Skills.handled_by_menu());
        assert!(!Shortcut::Subagents.handled_by_menu());
        assert!(!Shortcut::SessionRail.handled_by_menu());
        assert!(!Shortcut::StopGenerating.handled_by_menu());
    }
}
