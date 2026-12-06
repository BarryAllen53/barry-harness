use bh_router::{AgentRole, ToolAccess};

#[test]
fn read_only_roles_reject_hidden_writes_shell_network_and_delegation() {
    for role in [
        AgentRole::Researcher,
        AgentRole::Architect,
        AgentRole::Reviewer,
    ] {
        for name in ["read_file", "list_dir", "glob", "grep", "skill", "git_diff"] {
            assert!(role.permits_tool(name), "{} must allow {name}", role.name());
        }
        for name in [
            "write_file",
            "edit_file",
            "multi_edit",
            "task_background",
            "task_output",
            "task_stop",
            "delegate",
            "mcp__server__tool",
            "gh_issue_create",
            "unknown_tool",
        ] {
            assert!(
                !role.permits_tool(name),
                "{} must reject {name}",
                role.name()
            );
        }
        if role != AgentRole::Reviewer {
            assert!(!role.permits_tool("run_shell"));
        }
    }
}

#[test]
fn the_reviewer_can_run_commands_but_not_edit_files() {
    assert!(AgentRole::Reviewer.permits_tool("run_shell"));
    assert!(!AgentRole::Reviewer.permits_tool("write_file"));
    assert!(!AgentRole::Reviewer.permits_tool("edit_file"));
    assert!(!AgentRole::Reviewer.permits_tool_with("run_shell", ToolAccess::ReadOnly));
}

#[test]
fn code_roles_have_no_implicit_task_mcp_or_child_privileges() {
    for role in [AgentRole::Implementer, AgentRole::Tester] {
        for name in [
            "read_file",
            "write_file",
            "edit_file",
            "multi_edit",
            "run_shell",
            "skill",
        ] {
            assert!(role.permits_tool(name));
        }
        for name in [
            "delegate",
            "task_output",
            "task_stop",
            "task_background",
            "mcp__server__tool",
            "record_learning",
            "git_push",
            "unknown_tool",
        ] {
            assert!(!role.permits_tool(name));
        }
    }
}

#[test]
fn the_tool_access_setting_can_open_or_close_child_writes() {
    assert!(AgentRole::Researcher.permits_tool_with("write_file", ToolAccess::Write));
    assert!(AgentRole::Reviewer.permits_tool_with("run_shell", ToolAccess::Write));
    assert!(!AgentRole::Researcher.permits_tool_with("write_file", ToolAccess::ReadOnly));
    assert!(!AgentRole::Implementer.permits_tool_with("write_file", ToolAccess::ReadOnly));
    assert!(!AgentRole::Implementer.permits_tool_with("delegate", ToolAccess::Write));
    assert!(!AgentRole::Implementer.permits_tool_with("mcp__server__tool", ToolAccess::Write));
    assert_eq!(ToolAccess::parse("write"), ToolAccess::Write);
    assert_eq!(ToolAccess::parse("read_only"), ToolAccess::ReadOnly);
    assert_eq!(ToolAccess::parse("other"), ToolAccess::Role);
}

#[test]
fn only_supported_child_roles_are_accepted() {
    assert_eq!(AgentRole::parse("tester"), Some(AgentRole::Tester));
    assert_eq!(AgentRole::parse("reviewer"), Some(AgentRole::Reviewer));
    assert_eq!(AgentRole::parse("orchestrator"), None);
    assert_eq!(AgentRole::parse("Reviewer"), None);
    assert_eq!(AgentRole::parse("../implementer"), None);
}
