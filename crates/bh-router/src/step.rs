use bh_config::TrioCollections;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRole {
    Orchestrator,
    Researcher,
    Architect,
    Implementer,
    Reviewer,
    Tester,
}

impl AgentRole {
    pub const fn name(self) -> &'static str {
        match self {
            AgentRole::Orchestrator => "orchestrator",
            AgentRole::Researcher => "researcher",
            AgentRole::Architect => "architect",
            AgentRole::Implementer => "implementer",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Tester => "tester",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "researcher" => Some(Self::Researcher),
            "architect" => Some(Self::Architect),
            "implementer" => Some(Self::Implementer),
            "reviewer" => Some(Self::Reviewer),
            "tester" => Some(Self::Tester),
            _ => None,
        }
    }

    pub fn permits_tool(self, name: &str) -> bool {
        permits_read_tool(name)
            || (matches!(self, Self::Implementer | Self::Tester) && permits_write_tool(name))
            || (self == Self::Reviewer && name == "run_shell")
    }

    pub fn permits_tool_with(self, name: &str, access: ToolAccess) -> bool {
        match access {
            ToolAccess::Role => self.permits_tool(name),
            ToolAccess::ReadOnly => permits_read_tool(name),
            ToolAccess::Write => permits_read_tool(name) || permits_write_tool(name),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolAccess {
    #[default]
    Role,
    Write,
    ReadOnly,
}

impl ToolAccess {
    pub fn parse(value: &str) -> Self {
        match value {
            "write" => Self::Write,
            "read_only" => Self::ReadOnly,
            _ => Self::Role,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Role => "role",
            Self::Write => "write",
            Self::ReadOnly => "read_only",
        }
    }
}

const READ_GROUPS: [&str; 13] = [
    "calculate_",
    "code_measure_",
    "code_scan_",
    "data_json_",
    "data_table_",
    "file_peek_",
    "file_scan_",
    "git_compare_",
    "git_history_",
    "log_analyze_",
    "project_audit_",
    "system_info_",
    "text_tool_",
];

fn permits_read_tool(name: &str) -> bool {
    READ_GROUPS.iter().any(|group| name.starts_with(group))
        || matches!(
            name,
            "context_pack"
                | "find_similar_code"
                | "change_impact"
                | "affected_tests"
                | "dependency_graph"
                | "dead_code_scan"
                | "duplicate_code_scan"
                | "ast_search"
                | "trace_data_flow"
                | "api_contract_check"
                | "coverage_diff"
                | "benchmark_compare"
                | "diagnostics_diff"
                | "review_changes"
                | "verify_findings"
                | "tool_search"
                | "read_file"
                | "list_dir"
                | "glob"
                | "grep"
                | "skill"
                | "git_status"
                | "git_diff"
                | "git_log"
                | "git_branches"
                | "git_tags"
                | "git_worktrees"
                | "git_stash_list"
                | "git_show"
                | "git_blame"
                | "git_diff_stat"
                | "lsp_implementation"
                | "lsp_type_definition"
                | "lsp_declaration"
                | "lsp_document_symbols"
                | "lsp_workspace_symbols"
                | "lsp_signature_help"
                | "lsp_diagnostics"
                | "lsp_code_actions"
                | "lsp_format"
                | "lsp_rename"
                | "lsp_call_hierarchy"
                | "lsp_type_hierarchy"
                | "lsp_status"
                | "file_info"
                | "package_info_locked"
                | "package_info_duplicates"
                | "package_info_why"
                | "file_hash"
                | "json_read"
                | "file_compare"
                | "project_check"
                | "send_message"
        )
}

fn permits_write_tool(name: &str) -> bool {
    name.starts_with("file_change_")
        || matches!(
            name,
            "write_file"
                | "edit_file"
                | "multi_edit"
                | "run_shell"
                | "ast_replace"
                | "trace_execution"
                | "regression_check"
                | "verify_completion"
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collection {
    Superpowers,
    Gsd,
    Ponytail,
}

impl Collection {
    pub const fn enabled(self, collections: &TrioCollections) -> bool {
        match self {
            Collection::Superpowers => collections.superpowers,
            Collection::Gsd => collections.gsd,
            Collection::Ponytail => collections.ponytail,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub skill: &'static str,
    pub role: AgentRole,
    pub collection: Collection,
}

impl Step {
    pub const fn new(skill: &'static str, role: AgentRole, collection: Collection) -> Self {
        Self {
            skill,
            role,
            collection,
        }
    }
}
