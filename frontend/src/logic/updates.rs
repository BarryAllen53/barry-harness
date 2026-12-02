use crate::ipc::UpdatePhase;

pub const UP_TO_DATE: &str = "You're up to date.";
pub const BUSY_HINT: &str =
    "Barry is still replying. Update when it finishes, or stop the reply first.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Check,
    Install,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub action: Action,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Summary {
    Idle,
    Checking,
    UpToDate,
    Available { version: String },
    Downloading { percent: Option<u8> },
    Installing,
    Failed { action: Action, message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Banner {
    Offer { version: String, blocked: bool },
    Downloading { percent: Option<u8> },
    Installing,
    Failed { message: String, blocked: bool },
}

pub fn percent(downloaded: u64, total: Option<u64>) -> Option<u8> {
    let total = total.filter(|total| *total > 0)?;
    let value = u128::from(downloaded.min(total)) * 100 / u128::from(total);
    u8::try_from(value).ok()
}

pub fn summarize(phase: &UpdatePhase, failure: Option<&Failure>) -> Summary {
    match (phase, failure) {
        (UpdatePhase::Downloading { .. }, _) | (_, None) => from_phase(phase),
        (_, Some(failure)) => Summary::Failed {
            action: failure.action,
            message: failure.message.clone(),
        },
    }
}

fn from_phase(phase: &UpdatePhase) -> Summary {
    match phase {
        UpdatePhase::Idle => Summary::Idle,
        UpdatePhase::Checking => Summary::Checking,
        UpdatePhase::UpToDate => Summary::UpToDate,
        UpdatePhase::Available { version, .. } => Summary::Available {
            version: version.clone(),
        },
        UpdatePhase::Downloading {
            downloaded, total, ..
        } => match total.filter(|total| *total > 0) {
            Some(total) if *downloaded >= total => Summary::Installing,
            _ => Summary::Downloading {
                percent: percent(*downloaded, *total),
            },
        },
    }
}

pub fn banner(summary: &Summary, dismissed: Option<&str>, turn_running: bool) -> Option<Banner> {
    match summary {
        Summary::Available { version } if dismissed != Some(version.as_str()) => {
            Some(Banner::Offer {
                version: version.clone(),
                blocked: turn_running,
            })
        }
        Summary::Downloading { percent } => Some(Banner::Downloading { percent: *percent }),
        Summary::Installing => Some(Banner::Installing),
        Summary::Failed {
            action: Action::Install,
            message,
        } => Some(Banner::Failed {
            message: message.clone(),
            blocked: turn_running,
        }),
        _ => None,
    }
}

impl Summary {
    pub fn announcement(&self) -> Option<String> {
        match self {
            Self::Available { version } => Some(format!("Barry Harness {version} is available.")),
            Self::Downloading { .. } => Some("Downloading update.".to_owned()),
            Self::Installing => Some("Installing. Barry will restart.".to_owned()),
            Self::Failed { message, .. } => Some(message.clone()),
            Self::Idle | Self::Checking | Self::UpToDate => None,
        }
    }

    pub fn can_check(&self) -> bool {
        !matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing
        )
    }
}

pub fn begin_check(phase: &UpdatePhase) -> Option<UpdatePhase> {
    match phase {
        UpdatePhase::Checking | UpdatePhase::Downloading { .. } => None,
        _ => Some(UpdatePhase::Checking),
    }
}

pub fn begin_install(phase: &UpdatePhase) -> Option<UpdatePhase> {
    match phase {
        UpdatePhase::Available { version, .. } => Some(UpdatePhase::Downloading {
            version: version.clone(),
            downloaded: 0,
            total: None,
        }),
        _ => None,
    }
}

pub fn apply_available(phase: &UpdatePhase, version: String, notes: Option<String>) -> UpdatePhase {
    match phase {
        UpdatePhase::Downloading { .. } => phase.clone(),
        _ => UpdatePhase::Available { version, notes },
    }
}

pub fn apply_progress(
    phase: &UpdatePhase,
    downloaded: u64,
    total: Option<u64>,
) -> Option<UpdatePhase> {
    match phase {
        UpdatePhase::Available { version, .. } | UpdatePhase::Downloading { version, .. } => {
            Some(UpdatePhase::Downloading {
                version: version.clone(),
                downloaded,
                total,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Action, Banner, Failure, Summary, apply_available, apply_progress, banner, begin_check,
        begin_install, percent, summarize,
    };
    use crate::ipc::UpdatePhase;

    fn available(version: &str) -> UpdatePhase {
        UpdatePhase::Available {
            version: version.to_owned(),
            notes: None,
        }
    }

    fn downloading(downloaded: u64, total: Option<u64>) -> UpdatePhase {
        UpdatePhase::Downloading {
            version: "0.4.0".to_owned(),
            downloaded,
            total,
        }
    }

    fn failure(action: Action) -> Failure {
        Failure {
            action,
            message: "The download stopped.".to_owned(),
        }
    }

    #[test]
    fn percent_rounds_down_and_clamps() {
        assert_eq!(percent(0, Some(200)), Some(0));
        assert_eq!(percent(1, Some(3)), Some(33));
        assert_eq!(percent(200, Some(200)), Some(100));
        assert_eq!(percent(500, Some(200)), Some(100));
    }

    #[test]
    fn percent_is_unknown_without_a_usable_total() {
        assert_eq!(percent(10, None), None);
        assert_eq!(percent(10, Some(0)), None);
    }

    #[test]
    fn percent_survives_huge_sizes() {
        assert_eq!(percent(u64::MAX / 2, Some(u64::MAX)), Some(49));
    }

    #[test]
    fn summary_follows_the_phase() {
        assert_eq!(summarize(&UpdatePhase::Idle, None), Summary::Idle);
        assert_eq!(summarize(&UpdatePhase::Checking, None), Summary::Checking);
        assert_eq!(summarize(&UpdatePhase::UpToDate, None), Summary::UpToDate);
        assert_eq!(
            summarize(&available("0.4.0"), None),
            Summary::Available {
                version: "0.4.0".to_owned()
            }
        );
    }

    #[test]
    fn downloading_reports_percent_or_unknown() {
        assert_eq!(
            summarize(&downloading(50, Some(200)), None),
            Summary::Downloading { percent: Some(25) }
        );
        assert_eq!(
            summarize(&downloading(50, None), None),
            Summary::Downloading { percent: None }
        );
    }

    #[test]
    fn a_finished_download_means_installing() {
        assert_eq!(
            summarize(&downloading(200, Some(200)), None),
            Summary::Installing
        );
        assert_eq!(
            summarize(&downloading(0, Some(0)), None),
            Summary::Downloading { percent: None }
        );
    }

    #[test]
    fn a_failure_hides_the_phase_except_while_downloading() {
        let failed = failure(Action::Install);
        assert_eq!(
            summarize(&available("0.4.0"), Some(&failed)),
            Summary::Failed {
                action: Action::Install,
                message: failed.message.clone()
            }
        );
        assert_eq!(
            summarize(&downloading(1, Some(2)), Some(&failed)),
            Summary::Downloading { percent: Some(50) }
        );
    }

    #[test]
    fn offer_is_blocked_while_a_turn_runs() {
        let summary = summarize(&available("0.4.0"), None);
        assert_eq!(
            banner(&summary, None, false),
            Some(Banner::Offer {
                version: "0.4.0".to_owned(),
                blocked: false
            })
        );
        assert_eq!(
            banner(&summary, None, true),
            Some(Banner::Offer {
                version: "0.4.0".to_owned(),
                blocked: true
            })
        );
    }

    #[test]
    fn later_hides_only_that_version() {
        let summary = summarize(&available("0.4.0"), None);
        assert_eq!(banner(&summary, Some("0.4.0"), false), None);
        assert!(banner(&summary, Some("0.3.9"), false).is_some());
    }

    #[test]
    fn banner_covers_progress_and_install() {
        assert_eq!(
            banner(&Summary::Downloading { percent: None }, Some("0.4.0"), true),
            Some(Banner::Downloading { percent: None })
        );
        assert_eq!(
            banner(&Summary::Installing, None, false),
            Some(Banner::Installing)
        );
    }

    #[test]
    fn banner_shows_install_failures_but_not_check_failures() {
        let install = summarize(&available("0.4.0"), Some(&failure(Action::Install)));
        assert_eq!(
            banner(&install, Some("0.4.0"), false),
            Some(Banner::Failed {
                message: "The download stopped.".to_owned(),
                blocked: false
            })
        );
        let check = summarize(&UpdatePhase::Idle, Some(&failure(Action::Check)));
        assert_eq!(banner(&check, None, false), None);
        assert_eq!(banner(&Summary::UpToDate, None, false), None);
    }

    #[test]
    fn announcements_ignore_progress_and_quiet_phases() {
        let first = Summary::Downloading { percent: Some(3) };
        let later = Summary::Downloading { percent: Some(90) };
        assert_eq!(first.announcement(), later.announcement());
        assert!(first.announcement().is_some());
        assert_eq!(Summary::Idle.announcement(), None);
        assert_eq!(Summary::Checking.announcement(), None);
        assert_eq!(Summary::UpToDate.announcement(), None);
        assert_eq!(
            Summary::Available {
                version: "0.4.0".to_owned()
            }
            .announcement(),
            Some("Barry Harness 0.4.0 is available.".to_owned())
        );
    }

    #[test]
    fn checking_is_blocked_while_busy() {
        assert!(Summary::Idle.can_check());
        assert!(Summary::UpToDate.can_check());
        assert!(
            Summary::Failed {
                action: Action::Check,
                message: String::new()
            }
            .can_check()
        );
        assert!(!Summary::Checking.can_check());
        assert!(!Summary::Downloading { percent: None }.can_check());
        assert!(!Summary::Installing.can_check());
    }

    #[test]
    fn begin_check_only_starts_when_idle_enough() {
        assert_eq!(
            begin_check(&UpdatePhase::UpToDate),
            Some(UpdatePhase::Checking)
        );
        assert_eq!(
            begin_check(&available("0.4.0")),
            Some(UpdatePhase::Checking)
        );
        assert_eq!(begin_check(&UpdatePhase::Checking), None);
        assert_eq!(begin_check(&downloading(1, None)), None);
    }

    #[test]
    fn begin_install_needs_an_available_update() {
        assert_eq!(
            begin_install(&available("0.4.0")),
            Some(downloading(0, None))
        );
        assert_eq!(begin_install(&UpdatePhase::Idle), None);
        assert_eq!(begin_install(&downloading(1, None)), None);
    }

    #[test]
    fn a_new_offer_never_interrupts_a_download() {
        let running = downloading(5, Some(10));
        assert_eq!(apply_available(&running, "0.5.0".to_owned(), None), running);
        assert_eq!(
            apply_available(&UpdatePhase::UpToDate, "0.5.0".to_owned(), None),
            available("0.5.0")
        );
    }

    #[test]
    fn progress_needs_a_known_version() {
        assert_eq!(
            apply_progress(&available("0.4.0"), 5, Some(10)),
            Some(downloading(5, Some(10)))
        );
        assert_eq!(
            apply_progress(&downloading(5, Some(10)), 8, Some(10)),
            Some(downloading(8, Some(10)))
        );
        assert_eq!(apply_progress(&UpdatePhase::Idle, 5, Some(10)), None);
    }
}
