use std::path::Path;

use bh_config::Settings;
use bh_types::{Stability, SystemSegment};

use crate::{
    classifier::{TaskKind, classify},
    matrix::route,
    segment::segment,
    state::{Phase, approve_phase, current_phase, gsd_project, open_phase, restart_after_ship},
};

pub const MAX_SEGMENT_CHARS: usize = 2_400;
const SUGGESTION: &str =
    "\nTell the user in one line which pipeline you are following before you start.\n";

pub fn decide_segment(
    message: &str,
    project: Option<&Path>,
    settings: &Settings,
    installed: &[String],
) -> Option<SystemSegment> {
    if !settings.trio.enabled {
        return None;
    }
    let project = project?;
    let gsd = gsd_project(project) && settings.trio.collections.gsd;
    let text = message.trim().to_lowercase();
    let approval = matches!(text.as_str(), "approve phase" | "fazı onayla");
    let continuation = matches!(text.as_str(), "continue" | "devam" | "devam et");
    let saved = if gsd { current_phase(project) } else { None };
    let kind = classify(message)
        .or_else(|| (saved.is_some() && (approval || continuation)).then_some(TaskKind::Feature))?;
    route(kind, gsd, saved, installed, &settings.trio.collections)?;
    let phase = if gsd && kind == TaskKind::Feature {
        if approval {
            approve_phase(project)
                .inspect_err(
                    |error| tracing::warn!(%error, "the Trio phase approval was not saved"),
                )
                .ok()
                .flatten()
                .or(saved)
        } else if saved == Some(Phase::Ship) && !continuation {
            restart_after_ship(project).or(saved)
        } else {
            open_phase(project)
        }
    } else {
        None
    };
    let routing = route(kind, gsd, phase, installed, &settings.trio.collections)?;
    let mut text = segment(&routing).text;
    if settings.trio.automation_level == "suggest" {
        text.push_str(SUGGESTION);
    }
    if text.chars().count() > MAX_SEGMENT_CHARS {
        return None;
    }
    Some(SystemSegment {
        text,
        stability: Stability::Session,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use bh_config::Settings;

    use super::decide_segment;

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("bh-router-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn settings() -> Settings {
        Settings::default()
    }

    fn installed() -> Vec<String> {
        [
            "ponytail",
            "gsd",
            "brainstorming",
            "writing-plans",
            "test-driven-development",
            "requesting-code-review",
            "verification-before-completion",
        ]
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
    }

    fn gsd_project(name: &str) -> PathBuf {
        let project = scratch(name);
        std::fs::create_dir_all(project.join(".planning")).unwrap();
        std::fs::write(project.join(".planning/ROADMAP.md"), "# Roadmap").unwrap();
        project
    }

    #[test]
    fn a_gsd_feature_initializes_the_phase_state() {
        let project = gsd_project("initialize");
        let built = decide_segment(
            "add a --verbose flag to build",
            Some(&project),
            &settings(),
            &installed(),
        )
        .expect("the turn is routed");
        assert!(built.text.contains("The project phase is spec."));
        assert!(project.join(".barry/trio/STATE.md").is_file());
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_quick_fix_leaves_the_phase_state_untouched() {
        let project = gsd_project("quick-fix");
        decide_segment(
            "fix the crash on startup",
            Some(&project),
            &settings(),
            &installed(),
        )
        .expect("the turn is routed");
        assert!(!project.join(".barry").exists());
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_chat_message_writes_nothing() {
        let project = gsd_project("chat");
        assert_eq!(
            decide_segment("hey", Some(&project), &settings(), &installed()),
            None
        );
        assert!(!project.join(".barry").exists());
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_disabled_gsd_collection_routes_without_phases() {
        let project = gsd_project("no-gsd");
        let mut current = settings();
        current.trio.collections.gsd = false;
        let built = decide_segment(
            "add a --verbose flag to build",
            Some(&project),
            &current,
            &installed(),
        )
        .expect("the turn is routed");
        assert!(!built.text.contains("The project phase is"));
        assert!(!project.join(".barry").exists());
        std::fs::remove_dir_all(project).ok();
    }
}
