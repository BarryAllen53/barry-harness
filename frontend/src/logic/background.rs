use super::{
    reducer::{SubagentView, TurnView},
    transcript::Ending,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Working,
    NeedsYou,
    Finished,
    Failed,
}

impl Mark {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::NeedsYou => "Needs you",
            Self::Finished => "Finished",
            Self::Failed => "Failed",
        }
    }

    pub fn class(self) -> &'static str {
        match self {
            Self::Working => "session-mark session-mark-working",
            Self::NeedsYou => "session-mark session-mark-needs-you",
            Self::Finished => "session-mark session-mark-finished",
            Self::Failed => "session-mark session-mark-failed",
        }
    }

    pub fn running(self) -> bool {
        matches!(self, Self::Working | Self::NeedsYou)
    }

    pub fn live(view: &TurnView) -> Self {
        let waits = |view: &TurnView| !view.questions().is_empty() || !view.approvals().is_empty();
        if waits(view)
            || view
                .all_subagents()
                .any(|child: &SubagentView| waits(&child.view))
        {
            Self::NeedsYou
        } else {
            Self::Working
        }
    }

    pub fn ended(ending: Option<&Ending>) -> Option<Self> {
        match ending {
            Some(Ending::Stopped) => None,
            Some(Ending::Failed(_)) => Some(Self::Failed),
            _ => Some(Self::Finished),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Mark;
    use crate::logic::{reducer::TurnView, transcript::Ending};
    use bh_types::ipc::{StreamFrame, ToolPreview};

    #[test]
    fn a_turn_that_waits_for_permission_asks_for_the_user() {
        let mut view = TurnView::default();
        assert_eq!(Mark::live(&view), Mark::Working);
        view.apply(StreamFrame::Approval {
            call_id: "c-1".to_owned(),
            name: "run_shell".to_owned(),
            preview: ToolPreview::default(),
            parts: Vec::new(),
        });
        assert_eq!(Mark::live(&view), Mark::NeedsYou);
        assert!(Mark::live(&view).running());
    }

    #[test]
    fn a_stopped_turn_leaves_no_mark() {
        assert_eq!(Mark::ended(Some(&Ending::Stopped)), None);
        assert_eq!(Mark::ended(Some(&Ending::Complete)), Some(Mark::Finished));
        assert!(!Mark::Finished.running());
    }
}
