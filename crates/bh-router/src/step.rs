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
        let read_only = matches!(
            name,
            "read_file"
                | "list_dir"
                | "glob"
                | "grep"
                | "skill"
                | "git_status"
                | "git_diff"
                | "git_log"
                | "project_check"
        );
        read_only
            || (matches!(self, Self::Implementer | Self::Tester)
                && matches!(
                    name,
                    "write_file" | "edit_file" | "multi_edit" | "run_shell"
                ))
    }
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
