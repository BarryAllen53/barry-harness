use bh_config::{Config, RoleModel, Settings, TrioSettings};

#[test]
fn old_trio_settings_gain_agents_and_learning_without_losing_toggles() {
    let settings: TrioSettings = serde_json::from_str(
        r#"{"enabled":false,"collections":{"gsd":false},"automationLevel":"auto"}"#,
    )
    .unwrap();
    assert!(!settings.enabled);
    assert!(!settings.collections.gsd);
    assert!(settings.agents.enabled);
    assert!(settings.agents.models.is_empty());
    assert!(settings.learning_enabled);
    assert_eq!(settings.automation_level, "auto");
}

#[test]
fn explicit_role_assignments_survive_a_config_reload() {
    let directory = std::env::temp_dir().join(format!("bh-trio-roles-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("settings.json");
    let mut settings = Settings::default();
    settings.trio.agents.models.insert(
        "reviewer".to_owned(),
        RoleModel {
            provider: "openai".to_owned(),
            model: "review-model".to_owned(),
        },
    );
    settings.trio.learning_enabled = false;
    let mut config = Config::open_at(path.clone());
    config.replace(settings).unwrap();
    let loaded = Config::open_at(path);
    let target = loaded
        .settings()
        .trio
        .agents
        .target("reviewer")
        .unwrap()
        .unwrap();
    assert_eq!(target.provider, "openai");
    assert_eq!(target.model, "review-model");
    assert!(!loaded.settings().trio.learning_enabled);
    assert!(
        loaded
            .settings()
            .trio
            .agents
            .target("architect")
            .unwrap()
            .is_none()
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn incomplete_explicit_targets_fail_instead_of_inheriting_the_chat_model() {
    let mut settings = TrioSettings::default();
    settings.agents.models.insert(
        "tester".to_owned(),
        RoleModel {
            provider: "custom-provider".to_owned(),
            model: String::new(),
        },
    );
    assert!(settings.agents.target("tester").is_err());
    assert!(settings.agents.target("orchestrator").is_err());
    let encoded = serde_json::to_string(&settings).unwrap();
    let decoded: TrioSettings = serde_json::from_str(&encoded).unwrap();
    assert!(decoded.agents.target("tester").is_err());
}
