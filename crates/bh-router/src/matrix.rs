use bh_config::TrioCollections;

use crate::{
    classifier::TaskKind,
    state::Phase,
    step::{AgentRole, Collection, Step},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routing {
    pub kind: TaskKind,
    pub phase: Option<Phase>,
    pub steps: Vec<Step>,
}

pub struct MatrixRow {
    pub kind: TaskKind,
    pub gsd_only: bool,
    pub tracks_phases: bool,
    pub steps: Option<&'static [Step]>,
}

const QUICK_FIX: &[Step] = &[Step::new(
    "ponytail",
    AgentRole::Implementer,
    Collection::Ponytail,
)];
const DOCS: &[Step] = &[Step::new(
    "ponytail",
    AgentRole::Implementer,
    Collection::Ponytail,
)];
const RESEARCH: &[Step] = &[Step::new(
    "brainstorming",
    AgentRole::Researcher,
    Collection::Superpowers,
)];
const RELEASE: &[Step] = &[Step::new(
    "verification-before-completion",
    AgentRole::Reviewer,
    Collection::Superpowers,
)];
const FEATURE: &[Step] = &[
    Step::new(
        "brainstorming",
        AgentRole::Architect,
        Collection::Superpowers,
    ),
    Step::new(
        "writing-plans",
        AgentRole::Architect,
        Collection::Superpowers,
    ),
    Step::new("ponytail", AgentRole::Implementer, Collection::Ponytail),
    Step::new(
        "test-driven-development",
        AgentRole::Implementer,
        Collection::Superpowers,
    ),
    Step::new("ponytail-review", AgentRole::Reviewer, Collection::Ponytail),
    Step::new(
        "requesting-code-review",
        AgentRole::Reviewer,
        Collection::Superpowers,
    ),
    Step::new(
        "verification-before-completion",
        AgentRole::Reviewer,
        Collection::Superpowers,
    ),
];
const GSD_SPEC: &[Step] = &[
    Step::new("gsd", AgentRole::Orchestrator, Collection::Gsd),
    Step::new(
        "brainstorming",
        AgentRole::Architect,
        Collection::Superpowers,
    ),
];
const GSD_PLAN: &[Step] = &[
    Step::new("gsd", AgentRole::Orchestrator, Collection::Gsd),
    Step::new(
        "writing-plans",
        AgentRole::Architect,
        Collection::Superpowers,
    ),
];
const GSD_EXECUTE: &[Step] = &[
    Step::new("gsd", AgentRole::Orchestrator, Collection::Gsd),
    Step::new("ponytail", AgentRole::Implementer, Collection::Ponytail),
    Step::new(
        "test-driven-development",
        AgentRole::Implementer,
        Collection::Superpowers,
    ),
    Step::new("ponytail-review", AgentRole::Reviewer, Collection::Ponytail),
    Step::new(
        "requesting-code-review",
        AgentRole::Reviewer,
        Collection::Superpowers,
    ),
];
const GSD_VERIFY: &[Step] = &[
    Step::new("gsd", AgentRole::Orchestrator, Collection::Gsd),
    Step::new(
        "verification-before-completion",
        AgentRole::Reviewer,
        Collection::Superpowers,
    ),
];

const GSD_SHIP: &[Step] = &[
    Step::new("gsd", AgentRole::Orchestrator, Collection::Gsd),
    Step::new(
        "finishing-a-development-branch",
        AgentRole::Reviewer,
        Collection::Superpowers,
    ),
];

fn gsd_feature_steps(phase: Phase) -> &'static [Step] {
    match phase {
        Phase::Spec => GSD_SPEC,
        Phase::Plan => GSD_PLAN,
        Phase::Execute => GSD_EXECUTE,
        Phase::Verify => GSD_VERIFY,
        Phase::Ship => GSD_SHIP,
    }
}

pub const MATRIX: [MatrixRow; 6] = [
    MatrixRow {
        kind: TaskKind::Feature,
        gsd_only: true,
        tracks_phases: true,
        steps: None,
    },
    MatrixRow {
        kind: TaskKind::Feature,
        gsd_only: false,
        tracks_phases: false,
        steps: Some(FEATURE),
    },
    MatrixRow {
        kind: TaskKind::QuickFix,
        gsd_only: false,
        tracks_phases: false,
        steps: Some(QUICK_FIX),
    },
    MatrixRow {
        kind: TaskKind::Research,
        gsd_only: false,
        tracks_phases: false,
        steps: Some(RESEARCH),
    },
    MatrixRow {
        kind: TaskKind::Docs,
        gsd_only: false,
        tracks_phases: false,
        steps: Some(DOCS),
    },
    MatrixRow {
        kind: TaskKind::Release,
        gsd_only: false,
        tracks_phases: false,
        steps: Some(RELEASE),
    },
];

pub fn route(
    kind: TaskKind,
    gsd_project: bool,
    phase: Option<Phase>,
    installed: &[String],
    collections: &TrioCollections,
) -> Option<Routing> {
    let gsd = gsd_project && collections.gsd;
    let row = MATRIX
        .iter()
        .find(|row| row.kind == kind && (!row.gsd_only || gsd))?;
    let phase = if row.tracks_phases {
        Some(phase.unwrap_or(Phase::Spec))
    } else {
        None
    };
    let selected = if row.tracks_phases {
        gsd_feature_steps(phase?)
    } else {
        row.steps?
    };
    let steps: Vec<Step> = selected
        .iter()
        .copied()
        .filter(|step| step.collection.enabled(collections))
        .filter(|step| installed.iter().any(|name| name == step.skill))
        .collect();
    if steps.is_empty() {
        return None;
    }
    Some(Routing { kind, phase, steps })
}

#[cfg(test)]
mod tests {
    use bh_config::TrioCollections;

    use super::{Routing, route};
    use crate::{classifier::TaskKind, state::Phase};

    fn all() -> TrioCollections {
        TrioCollections {
            superpowers: true,
            gsd: true,
            ponytail: true,
        }
    }

    fn installed(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    const SUPERPOWERS: [&str; 5] = [
        "brainstorming",
        "writing-plans",
        "test-driven-development",
        "requesting-code-review",
        "verification-before-completion",
    ];

    fn with_gsd_and_ponytail(mut names: Vec<&'static str>) -> Vec<String> {
        names.push("gsd");
        names.push("ponytail");
        installed(&names)
    }

    #[test]
    fn a_quick_fix_routes_to_ponytail_alone_without_a_phase() {
        let routing = route(
            TaskKind::QuickFix,
            false,
            Some(Phase::Execute),
            &installed(&["ponytail"]),
            &all(),
        )
        .expect("a quick fix routes");
        assert_eq!(routing.steps.len(), 1);
        assert_eq!(routing.steps[0].skill, "ponytail");
        assert_eq!(routing.phase, None);
    }

    #[test]
    fn a_feature_outside_gsd_runs_the_superpowers_pipeline_with_ponytail() {
        let routing = route(
            TaskKind::Feature,
            false,
            Some(Phase::Spec),
            &with_gsd_and_ponytail(SUPERPOWERS.to_vec()),
            &all(),
        )
        .expect("a feature routes");
        let mut expected: Vec<&str> = SUPERPOWERS.to_vec();
        expected.insert(2, "ponytail");
        let skills: Vec<&str> = routing.steps.iter().map(|step| step.skill).collect();
        assert_eq!(skills, expected);
        assert_eq!(routing.phase, None);
    }

    #[test]
    fn a_feature_inside_a_gsd_project_tracks_phases() {
        let routing = route(
            TaskKind::Feature,
            true,
            Some(Phase::Plan),
            &with_gsd_and_ponytail(SUPERPOWERS.to_vec()),
            &all(),
        )
        .expect("a feature in a gsd project routes");
        let skills: Vec<&str> = routing.steps.iter().map(|step| step.skill).collect();
        assert_eq!(skills, vec!["gsd", "writing-plans"]);
        assert_eq!(routing.phase, Some(Phase::Plan));
    }

    #[test]
    fn a_gsd_feature_loads_only_the_current_phase_steps() {
        let mut everything = SUPERPOWERS.to_vec();
        everything.push("verification-before-completion");
        let installed = with_gsd_and_ponytail(everything);
        let spec = route(
            TaskKind::Feature,
            true,
            Some(Phase::Spec),
            &installed,
            &all(),
        )
        .expect("the spec phase routes");
        let plan = route(
            TaskKind::Feature,
            true,
            Some(Phase::Plan),
            &installed,
            &all(),
        )
        .expect("the plan phase routes");
        let execute = route(
            TaskKind::Feature,
            true,
            Some(Phase::Execute),
            &installed,
            &all(),
        )
        .expect("the execute phase routes");
        let verify = route(
            TaskKind::Feature,
            true,
            Some(Phase::Verify),
            &installed,
            &all(),
        )
        .expect("the verify phase routes");
        let skills = |routing: &Routing| {
            routing
                .steps
                .iter()
                .map(|step| step.skill)
                .collect::<Vec<_>>()
        };
        assert_eq!(skills(&spec), vec!["gsd", "brainstorming"]);
        assert_eq!(skills(&plan), vec!["gsd", "writing-plans"]);
        assert_eq!(
            skills(&execute),
            vec![
                "gsd",
                "ponytail",
                "test-driven-development",
                "requesting-code-review"
            ]
        );
        assert_eq!(
            skills(&verify),
            vec!["gsd", "verification-before-completion"]
        );
    }

    #[test]
    fn a_gsd_feature_without_a_saved_phase_starts_at_spec() {
        let routing = route(
            TaskKind::Feature,
            true,
            None,
            &with_gsd_and_ponytail(SUPERPOWERS.to_vec()),
            &all(),
        )
        .expect("a feature in a gsd project routes");
        assert_eq!(routing.phase, Some(Phase::Spec));
    }

    #[test]
    fn a_research_task_routes_to_brainstorming() {
        let routing = route(
            TaskKind::Research,
            false,
            None,
            &installed(&["brainstorming"]),
            &all(),
        )
        .expect("a research task routes");
        assert_eq!(routing.steps[0].skill, "brainstorming");
        assert_eq!(routing.steps[0].role.name(), "researcher");
    }

    #[test]
    fn a_docs_task_routes_to_ponytail() {
        let routing = route(
            TaskKind::Docs,
            false,
            None,
            &installed(&["ponytail"]),
            &all(),
        )
        .expect("a docs task routes");
        assert_eq!(routing.steps[0].skill, "ponytail");
    }

    #[test]
    fn a_disabled_collection_contributes_no_step() {
        let no_gsd = TrioCollections {
            superpowers: true,
            gsd: false,
            ponytail: true,
        };
        let routing = route(
            TaskKind::Feature,
            true,
            Some(Phase::Spec),
            &with_gsd_and_ponytail(SUPERPOWERS.to_vec()),
            &no_gsd,
        )
        .expect("the superpowers steps still route");
        assert!(routing.steps.iter().all(|step| step.skill != "gsd"));
        assert_eq!(routing.phase, None);
        let nothing = route(
            TaskKind::QuickFix,
            false,
            None,
            &installed(&["ponytail"]),
            &TrioCollections {
                superpowers: true,
                gsd: true,
                ponytail: false,
            },
        );
        assert_eq!(nothing, None);
    }

    #[test]
    fn a_skill_that_is_not_installed_is_left_out() {
        let routing = route(
            TaskKind::Feature,
            false,
            None,
            &installed(&["writing-plans", "test-driven-development"]),
            &all(),
        )
        .expect("the installed steps route");
        let skills: Vec<&str> = routing.steps.iter().map(|step| step.skill).collect();
        assert_eq!(skills, vec!["writing-plans", "test-driven-development"]);
    }

    #[test]
    fn a_task_with_no_installed_skill_does_not_route() {
        assert_eq!(route(TaskKind::QuickFix, false, None, &[], &all()), None);
    }
}
