use bh_config::TrioCollections;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRole {
    Orchestrator,
    Researcher,
    Architect,
    Implementer,
    Reviewer,
}

impl AgentRole {
    pub const fn name(self) -> &'static str {
        match self {
            AgentRole::Orchestrator => "orchestrator",
            AgentRole::Researcher => "researcher",
            AgentRole::Architect => "architect",
            AgentRole::Implementer => "implementer",
            AgentRole::Reviewer => "reviewer",
        }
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
