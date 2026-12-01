use std::{fs, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Spec,
    Plan,
    Execute,
    Verify,
    Ship,
}

impl Phase {
    pub const fn name(self) -> &'static str {
        match self {
            Phase::Spec => "spec",
            Phase::Plan => "plan",
            Phase::Execute => "execute",
            Phase::Verify => "verify",
            Phase::Ship => "ship",
        }
    }

    pub const fn gate(self) -> (&'static str, &'static str) {
        match self {
            Phase::Spec => ("plan", "the spec file exists under docs/superpowers/specs"),
            Phase::Plan => (
                "execute",
                "the plan file exists under docs/superpowers/plans",
            ),
            Phase::Execute => ("verify", "the project tests pass and the diff is reviewed"),
            Phase::Verify => ("ship", "the user accepts the walkthrough"),
            Phase::Ship => ("complete", "the user chooses how to deliver the change"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "spec" => Some(Phase::Spec),
            "plan" => Some(Phase::Plan),
            "execute" => Some(Phase::Execute),
            "verify" => Some(Phase::Verify),
            "ship" => Some(Phase::Ship),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseState {
    pub phase: Phase,
    pub specs_baseline: usize,
    pub plans_baseline: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Artifacts {
    pub specs: usize,
    pub plans: usize,
}

pub fn gsd_project(project: &Path) -> bool {
    project.join(".planning").join("ROADMAP.md").is_file()
}

pub fn load_state(project: &Path) -> Option<PhaseState> {
    let path = project.join(".barry").join("trio").join("STATE.md");
    parse(&fs::read_to_string(path).ok()?)
}

pub fn save_state(project: &Path, state: &PhaseState) -> std::io::Result<()> {
    let dir = project.join(".barry").join("trio");
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("STATE.md"),
        format!(
            "---\nphase: {}\nspecs baseline: {}\nplans baseline: {}\n---\n",
            state.phase.name(),
            state.specs_baseline,
            state.plans_baseline
        ),
    )
}

pub fn detect_artifacts(project: &Path) -> Artifacts {
    Artifacts {
        specs: count_files(&project.join("docs").join("superpowers").join("specs")),
        plans: count_files(&project.join("docs").join("superpowers").join("plans")),
    }
}

pub fn advance(state: PhaseState, artifacts: &Artifacts) -> PhaseState {
    let phase = match state.phase {
        Phase::Spec if artifacts.specs > state.specs_baseline => Phase::Plan,
        Phase::Plan if artifacts.plans > state.plans_baseline => Phase::Execute,
        phase => phase,
    };
    PhaseState { phase, ..state }
}

pub fn current_phase(project: &Path) -> Option<Phase> {
    load_state(project).map(|state| state.phase)
}

pub fn verified(project: &Path) -> bool {
    fs::read_to_string(project.join(".barry/trio/TEST_RESULT"))
        .is_ok_and(|reference| !reference.trim().is_empty())
}

pub fn approve_phase(project: &Path) -> std::io::Result<Option<Phase>> {
    let Some(state) = load_state(project) else {
        return Ok(None);
    };
    let mut next = advance(state, &detect_artifacts(project));
    match state.phase {
        Phase::Execute
            if fs::read_to_string(project.join(".barry/trio/TEST_RESULT"))
                .is_ok_and(|reference| !reference.trim().is_empty()) =>
        {
            next.phase = Phase::Verify;
        }
        Phase::Verify => next.phase = Phase::Ship,
        _ => {}
    }
    if next.phase != state.phase {
        if next.phase == Phase::Execute {
            record_test_result(project, None)?;
        }
        save_state(project, &next)?;
    }
    Ok(Some(next.phase))
}

pub fn record_test_result(project: &Path, reference: Option<&str>) -> std::io::Result<()> {
    if reference.is_some() && current_phase(project) != Some(Phase::Execute) {
        return Ok(());
    }
    let path = project.join(".barry/trio/TEST_RESULT");
    if let Some(reference) = reference {
        fs::write(path, reference)
    } else {
        match fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

pub fn open_phase(project: &Path) -> Option<Phase> {
    let state = if let Some(state) = load_state(project) {
        state
    } else {
        let artifacts = detect_artifacts(project);
        let initial = PhaseState {
            phase: Phase::Spec,
            specs_baseline: artifacts.specs,
            plans_baseline: artifacts.plans,
        };
        if let Err(error) = save_state(project, &initial) {
            tracing::warn!(%error, "the Trio phase state was not saved");
        }
        initial
    };
    Some(state.phase)
}

pub fn restart_after_ship(project: &Path) -> Option<Phase> {
    let state = load_state(project)?;
    if state.phase != Phase::Ship {
        return Some(state.phase);
    }
    let artifacts = detect_artifacts(project);
    let fresh = PhaseState {
        phase: Phase::Spec,
        specs_baseline: artifacts.specs,
        plans_baseline: artifacts.plans,
    };
    if let Err(error) = save_state(project, &fresh) {
        tracing::warn!(%error, "the Trio phase state was not saved");
        return None;
    }
    if let Err(error) = record_test_result(project, None) {
        tracing::warn!(%error, "the Trio test result was not cleared");
    }
    Some(fresh.phase)
}

fn parse(text: &str) -> Option<PhaseState> {
    let mut phase = None;
    let mut specs_baseline = 0;
    let mut plans_baseline = 0;
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("phase:") {
            phase = Phase::parse(value);
        } else if let Some(value) = line.strip_prefix("specs baseline:") {
            specs_baseline = value.trim().parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("plans baseline:") {
            plans_baseline = value.trim().parse().unwrap_or(0);
        }
    }
    Some(PhaseState {
        phase: phase?,
        specs_baseline,
        plans_baseline,
    })
}

fn count_files(directory: &Path) -> usize {
    fs::read_dir(directory).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_file())
            .count()
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        Artifacts, Phase, PhaseState, advance, current_phase, detect_artifacts, gsd_project,
        load_state, open_phase, save_state,
    };

    fn scratch(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("bh-state-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn state(phase: Phase) -> PhaseState {
        PhaseState {
            phase,
            specs_baseline: 0,
            plans_baseline: 0,
        }
    }

    #[test]
    fn a_saved_state_loads_back_unchanged() {
        let project = scratch("round-trip");
        let saved = PhaseState {
            phase: Phase::Execute,
            specs_baseline: 2,
            plans_baseline: 1,
        };
        save_state(&project, &saved).unwrap();
        assert_eq!(load_state(&project), Some(saved));
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_project_without_a_state_file_has_no_phase() {
        let project = scratch("no-state");
        assert_eq!(load_state(&project), None);
        assert_eq!(current_phase(&project), None);
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_new_spec_advances_the_phase_to_plan() {
        let advanced = advance(state(Phase::Spec), &Artifacts { specs: 1, plans: 0 });
        assert_eq!(advanced.phase, Phase::Plan);
    }

    #[test]
    fn a_plan_gate_without_a_plan_file_does_not_advance() {
        let project = scratch("gate-refused");
        std::fs::create_dir_all(project.join("docs/superpowers/specs")).unwrap();
        std::fs::write(project.join("docs/superpowers/specs/one.md"), "spec").unwrap();
        save_state(&project, &state(Phase::Plan)).unwrap();
        assert_eq!(current_phase(&project), Some(Phase::Plan));
        std::fs::write(project.join("docs/superpowers/plans"), "").ok();
        assert_eq!(detect_artifacts(&project).plans, 0);
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn artifacts_are_counted_from_the_superpowers_folders() {
        let project = scratch("artifacts");
        std::fs::create_dir_all(project.join("docs/superpowers/specs")).unwrap();
        std::fs::create_dir_all(project.join("docs/superpowers/plans")).unwrap();
        std::fs::write(project.join("docs/superpowers/specs/one.md"), "spec").unwrap();
        std::fs::write(project.join("docs/superpowers/plans/one.md"), "plan").unwrap();
        assert_eq!(detect_artifacts(&project), Artifacts { specs: 1, plans: 1 });
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_project_without_a_state_file_starts_at_spec_and_persists() {
        let project = scratch("open-phase");
        std::fs::create_dir_all(project.join("docs/superpowers/specs")).unwrap();
        std::fs::write(project.join("docs/superpowers/specs/one.md"), "spec").unwrap();
        assert_eq!(open_phase(&project), Some(Phase::Spec));
        assert_eq!(
            load_state(&project),
            Some(PhaseState {
                phase: Phase::Spec,
                specs_baseline: 1,
                plans_baseline: 0,
            })
        );
        std::fs::remove_dir_all(project).ok();
    }

    #[test]
    fn a_state_that_cannot_be_saved_still_routes() {
        let file = std::env::temp_dir().join(format!("bh-state-{}-blocked", std::process::id()));
        std::fs::write(&file, "not a directory").unwrap();
        assert_eq!(open_phase(&file), Some(Phase::Spec));
        std::fs::remove_file(file).ok();
    }

    #[test]
    fn a_gsd_project_is_detected_by_its_roadmap() {
        let project = scratch("gsd");
        assert!(!gsd_project(&project));
        std::fs::create_dir_all(project.join(".planning")).unwrap();
        std::fs::write(project.join(".planning/ROADMAP.md"), "# Roadmap").unwrap();
        assert!(gsd_project(&project));
        std::fs::remove_dir_all(project).ok();
    }
}
