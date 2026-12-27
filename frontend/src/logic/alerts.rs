use crate::ipc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Reply,
    Question,
    Error,
    Approval,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Reply => "Reply ready",
            Self::Question => "Barry has a question",
            Self::Error => "A turn failed",
            Self::Approval => "Barry needs permission",
        }
    }

    fn wanted(self, settings: &ipc::NotificationsSettings) -> bool {
        match self {
            Self::Reply => settings.on_reply,
            Self::Question => settings.on_question,
            Self::Error => settings.on_error,
            Self::Approval => settings.on_approval,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub title: &'static str,
    pub body: String,
}

#[must_use]
pub fn alert(
    kind: Kind,
    settings: &ipc::NotificationsSettings,
    focused: bool,
    detail: &str,
) -> Option<Alert> {
    if !settings.enabled || !kind.wanted(settings) {
        return None;
    }
    if settings.only_when_unfocused && focused {
        return None;
    }
    Some(Alert {
        title: kind.title(),
        body: if settings.preview {
            shorten(detail, settings.preview_chars)
        } else {
            String::new()
        },
    })
}

fn shorten(text: &str, max: u16) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let max = usize::from(max);
    if flat.chars().count() <= max {
        return flat;
    }
    let kept: String = flat.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::{Kind, alert};
    use crate::ipc;

    fn settings() -> ipc::NotificationsSettings {
        ipc::NotificationsSettings::default()
    }

    #[test]
    fn a_finished_reply_gets_its_opening_line() {
        let shown = alert(
            Kind::Reply,
            &settings(),
            false,
            "The build is done.  It passed.",
        )
        .expect("a reply notifies when nobody is watching");
        assert_eq!(shown.title, "Reply ready");
        assert_eq!(shown.body, "The build is done. It passed.");
    }

    #[test]
    fn a_window_in_front_stays_quiet() {
        assert_eq!(alert(Kind::Reply, &settings(), true, "done"), None);
        let mut loud = settings();
        loud.only_when_unfocused = false;
        assert!(alert(Kind::Reply, &loud, true, "done").is_some());
    }

    #[test]
    fn each_switch_silences_its_own_kind() {
        let mut quiet = settings();
        quiet.on_reply = false;
        assert_eq!(alert(Kind::Reply, &quiet, false, "done"), None);
        assert!(alert(Kind::Question, &quiet, false, "which one?").is_some());

        let mut off = settings();
        off.enabled = false;
        assert_eq!(alert(Kind::Error, &off, false, "broke"), None);
        assert_eq!(alert(Kind::Question, &off, false, "which one?"), None);
    }

    #[test]
    fn a_permission_request_notifies_unless_its_switch_is_off() {
        let shown = alert(Kind::Approval, &settings(), false, "Run a command")
            .expect("a permission request notifies when nobody is watching");
        assert_eq!(shown.title, "Barry needs permission");
        assert_eq!(shown.body, "Run a command");

        let mut quiet = settings();
        quiet.on_approval = false;
        assert_eq!(alert(Kind::Approval, &quiet, false, "Run a command"), None);
        assert!(alert(Kind::Reply, &quiet, false, "done").is_some());
    }

    #[test]
    fn a_long_answer_is_cut_to_the_configured_length() {
        let text = "word ".repeat(200);
        let mut short = settings();
        short.preview_chars = 40;
        let shown = alert(Kind::Reply, &short, false, &text).unwrap();
        assert_eq!(shown.body.chars().count(), 40);
        assert!(shown.body.ends_with('…'));
        assert!(!shown.body.contains("  "));
    }

    #[test]
    fn without_a_preview_only_the_title_is_sent() {
        let mut plain = settings();
        plain.preview = false;
        let shown = alert(Kind::Reply, &plain, false, "a long answer").unwrap();
        assert_eq!(shown.title, "Reply ready");
        assert_eq!(shown.body, String::new());
    }

    #[test]
    fn a_short_answer_is_kept_whole() {
        let mut short = settings();
        short.preview_chars = 40;
        let shown = alert(Kind::Question, &short, false, "Which file?").unwrap();
        assert_eq!(shown.body, "Which file?");
    }
}
