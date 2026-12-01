use std::fmt::Write as _;

use bh_types::Stability;

use crate::{classifier::TaskKind, matrix::Routing};

pub fn segment(routing: &Routing) -> bh_types::SystemSegment {
    let mut text = String::from(opening(routing.kind));
    text.push_str(
        "\n\nLoad each skill with the skill tool before the step that needs it, in this order:\n",
    );
    for (index, step) in routing.steps.iter().enumerate() {
        let _ = writeln!(
            text,
            "{}. skill {} as the {}",
            index + 1,
            step.skill,
            step.role.name()
        );
    }
    if let Some(phase) = routing.phase {
        let (next, gate) = phase.gate();
        let _ = writeln!(
            text,
            "\nThe project phase is {}. The gate to {} is: {}. Report the evidence and stop. Only the user's exact message \"approve phase\" or \"fazı onayla\" approves the gate. For execute, approval confirms a clean diff review and requires a saved successful cargo test result. For verify, approval accepts the walkthrough. Never approve your own phase or publish without a separate user request.",
            phase.name(),
            next,
            gate
        );
    }
    bh_types::SystemSegment {
        text,
        stability: Stability::Project,
    }
}

const fn opening(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Feature => {
            "Trio routes this request to a feature. Work through the pipeline below and do not skip a step."
        }
        TaskKind::QuickFix => {
            "Trio routes this request to a quick fix. Make the smallest change that fully solves it and change nothing else."
        }
        TaskKind::Research => {
            "Trio routes this request to research. Report findings and do not change code."
        }
        TaskKind::Docs => {
            "Trio routes this request to a documentation change. Edit the docs and leave the code alone."
        }
        TaskKind::Release => {
            "Trio routes this request to a release. Verify the change and prepare the release. Tagging, publishing and pushing require a separate user request."
        }
    }
}

#[cfg(test)]
mod tests {
    use bh_types::Stability;

    use super::segment;
    use crate::{
        classifier::TaskKind,
        matrix::{Routing, route},
        state::Phase,
        step::{AgentRole, Collection, Step},
    };

    fn installed() -> Vec<String> {
        [
            "ponytail",
            "gsd",
            "brainstorming",
            "writing-plans",
            "test-driven-development",
            "requesting-code-review",
        ]
        .iter()
        .map(|name| (*name).to_owned())
        .collect()
    }

    fn collections() -> bh_config::TrioCollections {
        bh_config::TrioCollections {
            superpowers: true,
            gsd: true,
            ponytail: true,
        }
    }

    #[test]
    fn the_segment_names_every_selected_skill_in_order() {
        let routing = route(
            TaskKind::Feature,
            true,
            Some(Phase::Execute),
            &installed(),
            &collections(),
        )
        .expect("the feature routes");
        let text = segment(&routing).text;
        let gsd = text.find("skill gsd").expect("gsd is named");
        let tdd = text
            .find("skill test-driven-development")
            .expect("tdd is named");
        assert!(gsd < tdd);
        assert!(text.contains("as the orchestrator"));
        assert!(text.contains("as the implementer"));
        assert!(text.contains("The project phase is execute."));
        assert!(text.contains("the project tests pass"));
    }

    #[test]
    fn a_segment_stays_under_the_character_budget() {
        let routing = route(
            TaskKind::Feature,
            true,
            Some(Phase::Spec),
            &installed(),
            &collections(),
        )
        .expect("the feature routes");
        assert!(segment(&routing).text.chars().count() < 2400);
    }

    #[test]
    fn the_segment_is_project_scoped() {
        let routing = Routing {
            kind: TaskKind::QuickFix,
            phase: None,
            steps: vec![Step::new(
                "ponytail",
                AgentRole::Implementer,
                Collection::Ponytail,
            )],
        };
        let built = segment(&routing);
        assert_eq!(built.stability, Stability::Project);
        assert!(!built.text.contains("phase"));
    }
}
