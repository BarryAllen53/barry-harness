use std::path::PathBuf;

use bh_config::Settings;
use bh_router::{
    Draft, FeedbackError, FeedbackStore, LearningRecord, RecordKind, RecordStatus, RunSummary,
    guidance,
};

fn project(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("bh-feedback-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn rule(text: &str) -> Draft {
    Draft {
        kind: RecordKind::Rule,
        text: text.to_owned(),
        steps: Vec::new(),
        task_kind: "feature".to_owned(),
        phase: None,
        evidence: "cargo test -p bh-router".to_owned(),
    }
}

#[test]
fn only_accepted_records_reach_the_prompt() {
    let root = project("accepted-only");
    let store = FeedbackStore::open(&root).unwrap();
    let record = store
        .record_learning(rule("Run the focused suite before the workspace suite."))
        .unwrap();
    let settings = Settings::default();
    assert_eq!(store.select("feature", None).unwrap(), Vec::new());
    assert_eq!(guidance(&root, &settings, "feature", None), None);
    store
        .set_status(&record.id, RecordStatus::Accepted)
        .unwrap();
    let chosen = store.select("feature", None).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].id, record.id);
    let segment = guidance(&root, &settings, "feature", None).expect("the accepted rule is quoted");
    assert!(segment.text.contains("Run the focused suite"));
    assert!(segment.text.contains("quoted project data"));
    store
        .set_status(&record.id, RecordStatus::Rejected)
        .unwrap();
    assert_eq!(guidance(&root, &settings, "feature", None), None);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_disabled_switch_keeps_records_but_adds_no_guidance() {
    let root = project("disabled");
    let store = FeedbackStore::open(&root).unwrap();
    let record = store
        .record_learning(rule("Keep the window small."))
        .unwrap();
    store
        .set_status(&record.id, RecordStatus::Accepted)
        .unwrap();
    let mut settings = Settings::default();
    settings.trio.learning_enabled = false;
    assert_eq!(guidance(&root, &settings, "feature", None), None);
    settings.trio.learning_enabled = true;
    settings.trio.enabled = false;
    assert_eq!(guidance(&root, &settings, "feature", None), None);
    assert_eq!(store.records().unwrap().len(), 1);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn only_matching_kind_and_phase_records_are_offered() {
    let root = project("matching");
    let store = FeedbackStore::open(&root).unwrap();
    let feature = store.record_learning(rule("Feature rule.")).unwrap();
    let docs = store
        .record_learning(Draft {
            task_kind: "docs".to_owned(),
            ..rule("Docs rule.")
        })
        .unwrap();
    let execute = store
        .record_learning(Draft {
            phase: Some("execute".to_owned()),
            ..rule("Execute rule.")
        })
        .unwrap();
    let everywhere = store
        .record_learning(Draft {
            task_kind: "*".to_owned(),
            ..rule("Rule for every task.")
        })
        .unwrap();
    for record in [&feature, &docs, &execute, &everywhere] {
        store
            .set_status(&record.id, RecordStatus::Accepted)
            .unwrap();
    }
    let chosen = store.select("feature", Some("execute")).unwrap();
    let ids: Vec<&str> = chosen.iter().map(|record| record.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            feature.id.as_str(),
            execute.id.as_str(),
            everywhere.id.as_str()
        ]
    );
    let ids: Vec<String> = store
        .select("release", Some("spec"))
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(ids, vec![everywhere.id.clone()]);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_workflow_keeps_at_most_eight_steps_and_five_hundred_characters() {
    let root = project("workflow-bounds");
    let store = FeedbackStore::open(&root).unwrap();
    let steps: Vec<String> = (0..9).map(|index| format!("step {index}")).collect();
    assert!(matches!(
        store.record_learning(Draft {
            kind: RecordKind::Workflow,
            steps,
            ..rule("Ship a release.")
        }),
        Err(FeedbackError::Invalid(_))
    ));
    assert!(matches!(
        store.record_learning(Draft {
            kind: RecordKind::Workflow,
            steps: vec!["x".repeat(500)],
            ..rule("Ship a release.")
        }),
        Err(FeedbackError::Invalid(_))
    ));
    assert!(matches!(
        store.record_learning(Draft {
            text: "x".repeat(501),
            ..rule("")
        }),
        Err(FeedbackError::Invalid(_))
    ));
    assert!(matches!(
        store.record_learning(rule("   ")),
        Err(FeedbackError::Invalid(_))
    ));
    let record = store
        .record_learning(Draft {
            kind: RecordKind::Workflow,
            steps: (0..8).map(|index| format!("step {index}")).collect(),
            ..rule("Ship a release.")
        })
        .unwrap();
    assert_eq!(record.steps.len(), 8);
    assert_eq!(store.records().unwrap().len(), 1);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn the_same_rule_is_recorded_once_and_a_rejected_rule_is_not_resurrected() {
    let root = project("dedup");
    let store = FeedbackStore::open(&root).unwrap();
    let first = store
        .record_learning(rule("Run tests before review."))
        .unwrap();
    let again = store
        .record_learning(rule("  run   tests before review. "))
        .unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(store.records().unwrap().len(), 1);
    store.set_status(&first.id, RecordStatus::Rejected).unwrap();
    let third = store
        .record_learning(rule("Run tests before review."))
        .unwrap();
    assert_eq!(third.id, first.id);
    assert_eq!(third.status, RecordStatus::Rejected);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_thousand_and_first_record_drops_the_oldest_and_the_run_list_is_capped() {
    let root = project("retention");
    let store = FeedbackStore::open(&root).unwrap();
    let first = store.record_learning(rule("First rule.")).unwrap();
    for index in 1..bh_router::feedback::MAX_RECORDS {
        store
            .record_learning(rule(&format!("rule {index}")))
            .unwrap();
    }
    store.record_learning(rule("the newest rule")).unwrap();
    let records = store.records().unwrap();
    assert_eq!(records.len(), bh_router::feedback::MAX_RECORDS);
    assert!(records.iter().all(|record| record.id != first.id));
    assert_eq!(records.last().unwrap().text, "the newest rule");
    for index in 0..bh_router::feedback::MAX_RUNS + 5 {
        store
            .record_run(RunSummary {
                run_id: format!("task-{index}"),
                outcome: "completed".to_owned(),
                ..RunSummary::default()
            })
            .unwrap();
    }
    let runs = store.runs().unwrap();
    assert_eq!(runs.len(), bh_router::feedback::MAX_RUNS);
    assert_eq!(
        runs.last().unwrap().run_id,
        format!("task-{}", bh_router::feedback::MAX_RUNS + 4)
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_missing_usage_count_stays_unknown() {
    let root = project("unknown-usage");
    let store = FeedbackStore::open(&root).unwrap();
    store
        .record_run(RunSummary {
            run_id: "task-1".to_owned(),
            role: Some("reviewer".to_owned()),
            outcome: "completed".to_owned(),
            input_tokens: None,
            output_tokens: None,
            ..RunSummary::default()
        })
        .unwrap();
    let runs = store.runs().unwrap();
    assert_eq!(runs[0].input_tokens, None);
    assert_eq!(runs[0].output_tokens, None);
    assert_eq!(runs[0].model_calls, None);
    let stored = std::fs::read_to_string(root.join(".barry/trio/learning.json")).unwrap();
    assert!(!stored.contains("\"inputTokens\": 0"));
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_legacy_snapshot_without_the_new_fields_loads() {
    let root = project("legacy");
    let path = root.join(".barry/trio");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("learning.json"), r#"{"version":1}"#).unwrap();
    let store = FeedbackStore::open(&root).unwrap();
    assert_eq!(store.records().unwrap(), Vec::<LearningRecord>::new());
    assert_eq!(store.runs().unwrap(), Vec::<RunSummary>::new());
    store.record_learning(rule("A new rule.")).unwrap();
    assert_eq!(store.records().unwrap().len(), 1);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_corrupt_file_is_reported_and_never_overwritten() {
    let root = project("corrupt");
    let directory = root.join(".barry/trio");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("learning.json");
    let original = "{ this is not json";
    std::fs::write(&file, original).unwrap();
    let store = FeedbackStore::open(&root).unwrap();
    assert!(matches!(store.records(), Err(FeedbackError::Corrupt(_))));
    assert!(matches!(
        store.record_learning(rule("A rule.")),
        Err(FeedbackError::Corrupt(_))
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    std::fs::write(&file, r#"{"version":99,"records":[]}"#).unwrap();
    assert!(matches!(store.records(), Err(FeedbackError::Corrupt(_))));
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn two_projects_never_share_a_rule() {
    let first = project("isolated-a");
    let second = project("isolated-b");
    let a = FeedbackStore::open(&first).unwrap();
    let b = FeedbackStore::open(&second).unwrap();
    let record = a
        .record_learning(rule("Only for the first project."))
        .unwrap();
    a.set_status(&record.id, RecordStatus::Accepted).unwrap();
    assert_eq!(b.records().unwrap(), Vec::new());
    let settings = Settings::default();
    assert!(guidance(&first, &settings, "feature", None).is_some());
    assert!(guidance(&second, &settings, "feature", None).is_none());
    std::fs::remove_dir_all(first).ok();
    std::fs::remove_dir_all(second).ok();
}

#[test]
fn concurrent_writers_keep_every_accepted_record() {
    let root = project("concurrent");
    let writers: Vec<_> = (0..8)
        .map(|index| {
            let root = root.clone();
            std::thread::spawn(move || {
                let store = FeedbackStore::open(&root).unwrap();
                for step in 0..5 {
                    store
                        .record_learning(rule(&format!("rule {index}-{step}")))
                        .unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }
    let store = FeedbackStore::open(&root).unwrap();
    let records = store.records().unwrap();
    assert_eq!(records.len(), 40);
    let unique: std::collections::HashSet<&str> =
        records.iter().map(|record| record.id.as_str()).collect();
    assert_eq!(unique.len(), 40);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn at_most_three_records_and_twelve_hundred_characters_are_injected() {
    let root = project("injection-cap");
    let store = FeedbackStore::open(&root).unwrap();
    let mut ids = Vec::new();
    for index in 0..5 {
        let record = store
            .record_learning(rule(&format!("rule {index} {}", "y".repeat(300))))
            .unwrap();
        store
            .set_status(&record.id, RecordStatus::Accepted)
            .unwrap();
        ids.push(record.id);
    }
    let chosen = store.select("feature", None).unwrap();
    assert_eq!(chosen.len(), 3);
    let chars: usize = chosen
        .iter()
        .map(|record| record.text.chars().count())
        .sum();
    assert!(chars <= bh_router::feedback::MAX_INJECTED_CHARS, "{chars}");
    assert_eq!(chosen[0].id, ids[0]);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_full_store_drops_rejected_then_pending_and_never_accepted_records() {
    let root = project("eviction-order");
    let store = FeedbackStore::open(&root).unwrap();
    let max = bh_router::feedback::MAX_RECORDS;
    let mut ids = Vec::new();
    for index in 0..max {
        ids.push(
            store
                .record_learning(rule(&format!("rule {index}")))
                .unwrap()
                .id,
        );
    }
    store.set_status(&ids[0], RecordStatus::Accepted).unwrap();
    store.set_status(&ids[5], RecordStatus::Rejected).unwrap();
    store.record_learning(rule("newest one")).unwrap();
    let kept: Vec<String> = store
        .records()
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(kept.len(), max);
    assert!(kept.contains(&ids[0]));
    assert!(kept.contains(&ids[1]));
    assert!(!kept.contains(&ids[5]));
    store.record_learning(rule("newest two")).unwrap();
    let kept: Vec<String> = store
        .records()
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(kept.len(), max);
    assert!(kept.contains(&ids[0]));
    assert!(!kept.contains(&ids[1]));
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_store_full_of_accepted_records_refuses_a_new_record() {
    let root = project("all-accepted");
    let store = FeedbackStore::open(&root).unwrap();
    for index in 0..bh_router::feedback::MAX_RECORDS {
        let record = store
            .record_learning(rule(&format!("rule {index}")))
            .unwrap();
        store
            .set_status(&record.id, RecordStatus::Accepted)
            .unwrap();
    }
    let before = store.records().unwrap();
    assert!(matches!(
        store.record_learning(rule("one too many")),
        Err(FeedbackError::Invalid(_))
    ));
    assert_eq!(store.records().unwrap(), before);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_record_too_long_for_the_remaining_budget_is_skipped_not_final() {
    let root = project("skip-long");
    let store = FeedbackStore::open(&root).unwrap();
    let mut ids = Vec::new();
    for (index, size) in [500, 500, 300, 100].into_iter().enumerate() {
        let record = store
            .record_learning(rule(&format!("{index}{}", "z".repeat(size - 1))))
            .unwrap();
        store
            .set_status(&record.id, RecordStatus::Accepted)
            .unwrap();
        ids.push(record.id);
    }
    let chosen: Vec<String> = store
        .select("feature", None)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect();
    assert_eq!(chosen, vec![ids[0].clone(), ids[1].clone(), ids[3].clone()]);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_record_cannot_be_moved_back_to_pending() {
    let root = project("no-pending");
    let store = FeedbackStore::open(&root).unwrap();
    let record = store.record_learning(rule("Decide once.")).unwrap();
    store
        .set_status(&record.id, RecordStatus::Accepted)
        .unwrap();
    assert!(matches!(
        store.set_status(&record.id, RecordStatus::Pending),
        Err(FeedbackError::Invalid(_))
    ));
    assert_eq!(store.records().unwrap()[0].status, RecordStatus::Accepted);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_linked_learning_folder_is_refused() {
    let root = project("symlink");
    let elsewhere = project("symlink-target");
    let barry = root.join(".barry");
    std::fs::create_dir_all(&barry).unwrap();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&elsewhere, barry.join("trio")).is_ok();
    #[cfg(not(windows))]
    let linked = std::os::unix::fs::symlink(&elsewhere, barry.join("trio")).is_ok();
    if linked {
        assert!(matches!(
            FeedbackStore::open(&root),
            Err(FeedbackError::UnsafePath)
        ));
        assert!(!elsewhere.join(".barry/trio/learning.json").exists());
    }
    std::fs::remove_dir_all(root).ok();
    std::fs::remove_dir_all(elsewhere).ok();
}

#[test]
fn the_injected_payload_holds_only_the_rule_and_stays_within_the_budget() {
    let root = project("injected-payload");
    let store = FeedbackStore::open(&root).unwrap();
    for index in 0..3 {
        let record = store
            .record_learning(Draft {
                evidence: "e".repeat(500),
                ..rule(&format!("{index}{}", "w".repeat(399)))
            })
            .unwrap();
        store
            .set_status(&record.id, RecordStatus::Accepted)
            .unwrap();
    }
    let segment =
        guidance(&root, &Settings::default(), "feature", None).expect("an accepted rule is quoted");
    let payload = segment.text.split_once('\n').unwrap().1;
    assert!(
        payload.chars().count() <= bh_router::feedback::MAX_INJECTED_CHARS,
        "{}",
        payload.chars().count()
    );
    let injected: Vec<serde_json::Value> = serde_json::from_str(payload).unwrap();
    assert_eq!(injected.len(), 2);
    assert!(injected.len() <= bh_router::feedback::MAX_INJECTED);
    for entry in &injected {
        let keys: Vec<&str> = entry
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert!(
            keys.iter()
                .all(|key| ["kind", "text", "steps"].contains(key)),
            "{keys:?}"
        );
    }
    assert!(!payload.contains("eee"));
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_linked_learning_file_is_refused() {
    let root = project("file-symlink");
    let elsewhere = project("file-symlink-target");
    let directory = root.join(".barry/trio");
    std::fs::create_dir_all(&directory).unwrap();
    let foreign = elsewhere.join("learning.json");
    let original = r#"{"version":1}"#;
    std::fs::write(&foreign, original).unwrap();
    #[cfg(windows)]
    let linked =
        std::os::windows::fs::symlink_file(&foreign, directory.join("learning.json")).is_ok();
    #[cfg(not(windows))]
    let linked = std::os::unix::fs::symlink(&foreign, directory.join("learning.json")).is_ok();
    if linked {
        let store = FeedbackStore::open(&root).unwrap();
        assert!(matches!(store.records(), Err(FeedbackError::UnsafePath)));
        assert!(matches!(
            store.record_learning(rule("A rule.")),
            Err(FeedbackError::UnsafePath)
        ));
        assert_eq!(std::fs::read_to_string(&foreign).unwrap(), original);
    }
    std::fs::remove_dir_all(root).ok();
    std::fs::remove_dir_all(elsewhere).ok();
}

#[test]
fn an_empty_learning_file_is_reported_and_kept() {
    let root = project("empty-file");
    let directory = root.join(".barry/trio");
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("learning.json");
    std::fs::write(&file, "").unwrap();
    let store = FeedbackStore::open(&root).unwrap();
    assert!(matches!(store.records(), Err(FeedbackError::Corrupt(_))));
    assert!(matches!(
        store.record_learning(rule("A rule.")),
        Err(FeedbackError::Corrupt(_))
    ));
    assert_eq!(std::fs::read(&file).unwrap(), Vec::<u8>::new());
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_save_leaves_one_complete_file_and_no_temporary_file() {
    let root = project("atomic-save");
    let store = FeedbackStore::open(&root).unwrap();
    store.record_learning(rule("Saved whole.")).unwrap();
    let names: Vec<String> = std::fs::read_dir(root.join(".barry/trio"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["learning.json".to_owned()]);
    let stored = std::fs::read_to_string(root.join(".barry/trio/learning.json")).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(parsed["records"][0]["text"], "Saved whole.");
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn an_unknown_status_or_record_id_is_refused() {
    let root = project("unknown-id");
    let store = FeedbackStore::open(&root).unwrap();
    assert_eq!(RecordStatus::parse("approved"), None);
    assert_eq!(
        RecordStatus::parse("accepted"),
        Some(RecordStatus::Accepted)
    );
    assert!(matches!(
        store.set_status("learning-9", RecordStatus::Accepted),
        Err(FeedbackError::Invalid(_))
    ));
    std::fs::remove_dir_all(root).ok();
}
