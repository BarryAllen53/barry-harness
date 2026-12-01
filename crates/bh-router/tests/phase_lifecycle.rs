use std::{fs, path::PathBuf};

use bh_config::Settings;
use bh_router::{Phase, approve_phase, decide_segment, load_state, record_test_result};

fn project(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bh-lifecycle-{}-{name}", std::process::id()));
    fs::create_dir_all(path.join(".planning")).unwrap();
    fs::write(path.join(".planning/ROADMAP.md"), "roadmap").unwrap();
    path
}

fn installed() -> Vec<String> {
    [
        "gsd",
        "brainstorming",
        "writing-plans",
        "ponytail",
        "test-driven-development",
        "verification-before-completion",
        "finishing-a-development-branch",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[test]
fn phases_require_artifacts_test_evidence_and_explicit_user_approval() {
    let path = project("gates");
    let settings = Settings::default();
    decide_segment("add a flag", Some(&path), &settings, &installed()).unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Spec));
    fs::create_dir_all(path.join("docs/superpowers/specs")).unwrap();
    fs::write(path.join("docs/superpowers/specs/feature.md"), "spec").unwrap();
    decide_segment("continue", Some(&path), &settings, &installed()).unwrap();
    assert_eq!(load_state(&path).unwrap().phase, Phase::Spec);
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Plan));
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Plan));
    fs::create_dir_all(path.join("docs/superpowers/plans")).unwrap();
    fs::write(path.join("docs/superpowers/plans/feature.md"), "plan").unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Execute));
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Execute));
    record_test_result(&path, Some("test-call-1")).unwrap();
    record_test_result(&path, None).unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Execute));
    record_test_result(&path, Some("test-call-2")).unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Verify));
    assert_eq!(load_state(&path).unwrap().phase, Phase::Verify);
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Ship));
    fs::remove_dir_all(path).unwrap();
}

#[test]
fn a_new_feature_after_ship_starts_a_fresh_cycle() {
    let path = project("restart");
    let settings = Settings::default();
    decide_segment("add a flag", Some(&path), &settings, &installed()).unwrap();
    fs::create_dir_all(path.join("docs/superpowers/specs")).unwrap();
    fs::write(path.join("docs/superpowers/specs/first.md"), "spec").unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Plan));
    fs::create_dir_all(path.join("docs/superpowers/plans")).unwrap();
    fs::write(path.join("docs/superpowers/plans/first.md"), "plan").unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Execute));
    record_test_result(&path, Some("call-1")).unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Verify));
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Ship));
    let resumed = decide_segment("devam et", Some(&path), &settings, &installed()).unwrap();
    assert!(resumed.text.contains("The project phase is ship."));
    let restarted =
        decide_segment("add a second flag", Some(&path), &settings, &installed()).unwrap();
    assert!(restarted.text.contains("The project phase is spec."));
    assert_eq!(load_state(&path).unwrap().phase, Phase::Spec);
    assert!(!path.join(".barry/trio/TEST_RESULT").is_file());
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Spec));
    fs::write(path.join("docs/superpowers/specs/second.md"), "spec").unwrap();
    assert_eq!(approve_phase(&path).unwrap(), Some(Phase::Plan));
    fs::remove_dir_all(path).unwrap();
}

#[test]
fn a_continuation_resumes_the_saved_phase_without_reclassifying_chat() {
    let path = project("continue");
    let settings = Settings::default();
    assert!(decide_segment("continue", Some(&path), &settings, &installed()).is_none());
    decide_segment("add a flag", Some(&path), &settings, &installed()).unwrap();
    let continued = decide_segment("devam et", Some(&path), &settings, &installed()).unwrap();
    assert!(continued.text.contains("The project phase is spec."));
    assert!(decide_segment("thanks", Some(&path), &settings, &installed()).is_none());
    assert_eq!(load_state(&path).unwrap().phase, Phase::Spec);
    fs::remove_dir_all(path).unwrap();
}

#[test]
fn missing_skills_do_not_create_phase_files() {
    let path = project("no-skills");
    assert!(decide_segment("add a flag", Some(&path), &Settings::default(), &[]).is_none());
    assert!(!path.join(".barry").exists());
    fs::remove_dir_all(path).unwrap();
}
