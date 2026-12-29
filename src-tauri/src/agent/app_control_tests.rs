use std::sync::Arc;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{Agent, Approvals, PermissionMode, app_config};
use crate::{app_control::testing::Memory, run_context::RunContext, test_dir::TestDir};

struct Desk {
    root: TestDir,
    extensions: bh_ext::Extensions,
    memory: Arc<Memory>,
    context: RunContext,
    approvals: Approvals,
}

impl Desk {
    fn new() -> Self {
        let root = TestDir::new("bh-control");
        let base = root.parent().unwrap();
        std::fs::create_dir_all(base.join("project")).unwrap();
        std::fs::create_dir_all(base.join("global")).unwrap();
        let memory = Arc::new(Memory::default());
        let mut context = RunContext::root("control".to_owned());
        context.app = Some(memory.clone());
        context.set_model("deepseek", "deepseek-v4.1");
        Self {
            extensions: bh_ext::Extensions::new(base.join("global")),
            root,
            memory,
            context,
            approvals: Approvals::default(),
        }
    }

    fn at(&self, path: &str) -> std::path::PathBuf {
        self.root.parent().unwrap().join(path)
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.at(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap()
    }

    async fn plan(&self, name: &str, args: Value) -> Result<app_config::Plan, String> {
        let project = self.at("project");
        app_config::plan(&self.agent(&project), &call(name, &args)).await
    }

    async fn apply(&self, act: app_config::Act) -> Result<String, String> {
        let project = self.at("project");
        app_config::apply(&self.agent(&project), act).await
    }

    async fn run(&self, name: &str, args: Value) -> Result<String, String> {
        let plan = self.plan(name, args).await?;
        self.apply(plan.act).await
    }

    fn agent<'a>(&'a self, project: &'a std::path::Path) -> Agent<'a> {
        Agent {
            session: "control",
            project: Some(project),
            permission: PermissionMode::Allow,
            shell: bh_tools::Shell::Auto,
            review: None,
            approvals: &self.approvals,
            cancel: CancellationToken::new(),
            correlation: "test",
            store: None,
            tasks: None,
            todos: None,
            extensions: Some(&self.extensions),
            text_tools: false,
            run: Some(&self.context),
        }
    }

    fn skill(&self, model: &str) -> String {
        self.extensions
            .read_skill(Some(&self.at("project")), "demo", Some(model))
            .unwrap()
    }
}

fn call(name: &str, args: &Value) -> bh_types::ToolUseBlock {
    bh_types::ToolUseBlock {
        call_id: bh_types::ToolCallId::new("call".to_owned()),
        name: name.to_owned(),
        arguments: bh_types::JsonText::new(args.to_string()).unwrap(),
        provider_item_id: None,
    }
}

#[tokio::test]
async fn a_plugin_skill_gets_versions_for_models_and_can_be_put_back() {
    let desk = Desk::new();
    desk.put(
        "global/plugins/pack/plugin.json",
        r#"{"name":"pack","version":"1.0.0","skills":["skills"]}"#,
    );
    desk.put(
        "global/plugins/pack/skills/demo/SKILL.md",
        "---\nname: demo\ndescription: Demo\n---\n\nplain steps\n",
    );
    desk.put("global/plugins/pack/skills/demo/data/table.csv", "a,b\n");
    let plan = desk
        .plan(
            "skill_save",
            json!({"name": "demo", "models": {"deepseek-4.1": "deep steps", "gpt 5": "gpt steps"}}),
        )
        .await
        .unwrap();
    let shown = plan.preview.diff.clone().unwrap();
    assert!(shown.contains("+ deep steps") && shown.contains("+ gpt steps"));
    assert!(!desk.at("global/skills/demo").exists());
    let saved = desk.apply(plan.act).await.unwrap();
    assert!(saved.contains("deepseek-4.1, gpt-5"), "{saved}");
    assert!(desk.skill("deepseek/deepseek-v4.1").contains("deep steps"));
    assert!(desk.skill("openai/gpt-5").contains("gpt steps"));
    assert!(desk.skill("google/gemini-3").contains("plain steps"));
    assert_eq!(desk.read("global/skills/demo/data/table.csv"), "a,b\n");
    let seen = desk
        .run("skill_inspect", json!({"name": "demo"}))
        .await
        .unwrap();
    assert!(
        seen.contains(r#""file_for_model":"models/deepseek-4.1.md""#),
        "{seen}"
    );

    desk.run(
        "skill_save",
        json!({"name": "demo", "description": "New: \"line\" here", "models": {"gpt-5": ""}}),
    )
    .await
    .unwrap();
    assert!(!desk.at("global/skills/demo/models/gpt-5.md").exists());
    assert!(
        desk.read("global/skills/demo/SKILL.md")
            .contains("plain steps")
    );
    let listed = desk.extensions.discover(None);
    assert_eq!(
        listed.skill("demo").unwrap().description,
        "New: 'line' here"
    );

    desk.run("change_undo", json!({})).await.unwrap();
    assert!(desk.skill("openai/gpt-5").contains("gpt steps"));
    desk.run("change_undo", json!({})).await.unwrap();
    assert!(!desk.at("global/skills/demo").exists());
    assert!(desk.at("global/removed/demo/SKILL.md").is_file());
    assert!(desk.skill("openai/gpt-5").contains("plain steps"));
    let error = desk.run("change_undo", json!({})).await.unwrap_err();
    assert!(error.contains("nothing to undo"), "{error}");
    let log = desk.run("change_history", json!({})).await.unwrap();
    assert_eq!(log.matches(r#""undone":true"#).count(), 2, "{log}");
}

#[tokio::test]
async fn a_single_file_skill_becomes_a_folder_and_back() {
    let desk = Desk::new();
    desk.put("project/.barry/skills/demo.md", "loose steps\n");
    desk.run(
        "skill_save",
        json!({"name": "demo", "models": {"deepseek": "deep steps"}}),
    )
    .await
    .unwrap();
    assert!(!desk.at("project/.barry/skills/demo.md").exists());
    assert!(desk.skill("a/deepseek-r1").contains("deep steps"));
    assert!(desk.skill("a/other").contains("loose steps"));
    desk.run("change_undo", json!({})).await.unwrap();
    assert_eq!(desk.read("project/.barry/skills/demo.md"), "loose steps\n");
    assert!(!desk.at("project/.barry/skills/demo").exists());
    desk.run("skill_remove", json!({"name": "demo"}))
        .await
        .unwrap();
    assert!(desk.at("project/.barry/removed/skills/demo.md").is_file());
    desk.run("change_undo", json!({})).await.unwrap();
    assert!(desk.at("project/.barry/skills/demo.md").is_file());
}

#[tokio::test]
async fn files_stay_inside_the_skill_and_late_changes_are_noticed() {
    let desk = Desk::new();
    for file in [
        "../out.md",
        "/abs.md",
        "C:/x.md",
        "a/../../x.md",
        "nul.txt",
        "SKILL.md",
        ".hidden",
        "a:b",
    ] {
        let mut files = serde_json::Map::new();
        files.insert(file.to_owned(), json!("text"));
        let args = json!({"name": "demo", "description": "d", "instructions": "i", "files": files});
        assert!(desk.plan("skill_save", args).await.is_err(), "{file}");
    }
    let error = desk
        .plan(
            "skill_save",
            json!({"name": "barry-harness", "instructions": "x"}),
        )
        .await
        .err()
        .unwrap();
    assert!(error.contains("part of Barry"), "{error}");

    let rules = json!({"text": "be brief", "scope": "project"});
    let plan = desk.plan("instructions_save", rules).await.unwrap();
    desk.put("project/AGENTS.md", "mine\n");
    let error = desk.apply(plan.act).await.unwrap_err();
    assert!(error.contains("changed in the meantime"), "{error}");
    assert_eq!(desk.read("project/AGENTS.md"), "mine\n");
    let log = desk.run("change_history", json!({})).await.unwrap();
    assert!(log.contains("No changes"), "{log}");

    let hidden = json!({"text": "ok\u{202e}evil"});
    let plan = desk.plan("instructions_save", hidden).await.unwrap();
    let shown = plan.preview.diff.unwrap();
    assert!(shown.contains("ok\\u{202e}evil"), "{shown}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_that_leaves_the_folder_is_refused() {
    let desk = Desk::new();
    std::fs::create_dir_all(desk.at("elsewhere")).unwrap();
    std::fs::create_dir_all(desk.at("project/.barry")).unwrap();
    std::os::unix::fs::symlink(desk.at("elsewhere"), desk.at("project/.barry/skills")).unwrap();
    let args = json!({"name": "demo", "description": "d", "instructions": "i", "scope": "project"});
    let error = desk.plan("skill_save", args).await.err().unwrap();
    assert!(error.contains("outside"), "{error}");
}

#[tokio::test]
async fn instructions_and_commands_are_saved_changed_and_undone() {
    let desk = Desk::new();
    desk.put("project/AGENTS.md", "first\n");
    desk.run(
        "instructions_save",
        json!({"scope": "project", "text": "second"}),
    )
    .await
    .unwrap();
    assert_eq!(desk.read("project/AGENTS.md"), "first\n\nsecond\n");
    desk.run(
        "instructions_save",
        json!({"model": "deepseek", "text": "think less"}),
    )
    .await
    .unwrap();
    let segments = desk
        .extensions
        .model_segments(None, "deepseek/deepseek-v4.1");
    assert!(segments[0].text.contains("think less"));
    let seen = desk.run("instructions_read", json!({})).await.unwrap();
    assert!(
        seen.contains("think less") && seen.contains("second"),
        "{seen}"
    );
    let kept = std::fs::read_to_string(desk.at("global/changes/000001.json")).unwrap();
    assert!(kept.contains("first"));

    desk.run(
        "command_save",
        json!({"name": "/team:ship", "scope": "project", "description": "Ship it", "prompt": "Ship $1"}),
    )
    .await
    .unwrap();
    let project = desk.at("project");
    assert_eq!(
        crate::slash::expand("/team:ship beta", Some(&project))
            .unwrap()
            .trim(),
        "Ship beta"
    );
    desk.run("change_undo", json!({"id": 1})).await.unwrap();
    assert_eq!(desk.read("project/AGENTS.md"), "first\n");
    assert!(desk.run("change_undo", json!({"id": 1})).await.is_err());
    desk.run("command_remove", json!({"name": "team:ship"}))
        .await
        .unwrap();
    assert!(crate::slash::expand("/team:ship beta", Some(&project)).is_none());
    assert!(
        desk.plan("command_save", json!({"name": "rewind", "prompt": "x"}))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn profiles_switch_settings_and_undo_restores_them() {
    let desk = Desk::new();
    desk.memory.settings.lock().unwrap().theme = "light".to_owned();
    desk.run(
        "profile_save",
        json!({"name": "Night", "changes": {"theme": "dark", "sandbox": "restricted"}, "keys": ["humanizer"]}),
    )
    .await
    .unwrap();
    assert_eq!(desk.memory.settings.lock().unwrap().theme, "light");
    let plan = desk
        .plan("profile_apply", json!({"name": "night"}))
        .await
        .unwrap();
    assert!(plan.preview.note.as_ref().unwrap().contains("sandbox"));
    assert!(
        plan.preview
            .note
            .as_ref()
            .unwrap()
            .contains("Allow it only")
    );
    desk.apply(plan.act).await.unwrap();
    assert_eq!(desk.memory.settings.lock().unwrap().theme, "dark");
    desk.run("change_undo", json!({})).await.unwrap();
    assert_eq!(desk.memory.settings.lock().unwrap().theme, "light");
    desk.run("settings_update", json!({"changes": {"theme": "dark"}}))
        .await
        .unwrap();
    desk.memory.settings.lock().unwrap().theme = "contrast".to_owned();
    let error = desk.run("change_undo", json!({})).await.unwrap_err();
    assert!(error.contains("changed since"), "{error}");
    let args = json!({"agent": "reviewer", "model": "openai/gpt-5"});
    desk.run("agent_model_set", args).await.unwrap();
    desk.run("change_undo", json!({})).await.unwrap();
    let settings = desk.memory.settings.lock().unwrap().clone();
    assert!(settings.trio.agents.models.is_empty());
}

#[tokio::test]
async fn providers_are_added_without_a_key_only_on_this_computer() {
    let desk = Desk::new();
    let args = json!({"id": "studio", "name": "LM Studio", "base_url": "http://localhost:1234/v1"});
    desk.run("provider_save", args).await.unwrap();
    let spec = desk.memory.settings.lock().unwrap().custom_providers[0].clone();
    assert_eq!(spec.auth, bh_types::AuthStyle::None);
    let moved = json!({"id": "studio", "base_url": "https://models.example.com/v1"});
    let plan = desk.plan("provider_save", moved).await.unwrap();
    let shown = plan.preview.diff.clone().unwrap();
    assert!(shown.contains("+ LM Studio at https://models.example.com/v1"));
    assert!(shown.contains("needs a key"), "{shown}");
    desk.apply(plan.act).await.unwrap();
    for args in [
        json!({"id": "far", "base_url": "https://a.example/v1", "needs_key": false}),
        json!({"id": "far", "base_url": "http://a.example/v1"}),
        json!({"id": "openai", "base_url": "https://a.example/v1"}),
        json!({"id": "far"}),
    ] {
        assert!(
            desk.plan("provider_save", args.clone()).await.is_err(),
            "{args}"
        );
    }
    desk.run("change_undo", json!({})).await.unwrap();
    let restored = desk.memory.settings.lock().unwrap().custom_providers[0].clone();
    assert_eq!(restored, spec);
    desk.memory.settings.lock().unwrap().provider = "studio".to_owned();
    assert!(
        desk.run("provider_remove", json!({"id": "studio"}))
            .await
            .is_err()
    );
    desk.memory.settings.lock().unwrap().provider = "openai".to_owned();
    desk.run("provider_remove", json!({"id": "studio"}))
        .await
        .unwrap();
    let left = desk.memory.settings.lock().unwrap().custom_providers.len();
    assert_eq!(left, 0);
}
