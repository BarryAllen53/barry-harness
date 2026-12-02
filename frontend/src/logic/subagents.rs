use std::collections::HashSet;

use bh_types::ipc::CloseReason;

use crate::logic::reducer::SubagentView;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Finished,
    Stopped,
    Failed(String),
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Self::Running => "Running".to_owned(),
            Self::Finished => "Finished".to_owned(),
            Self::Stopped => "Stopped".to_owned(),
            Self::Failed(message) => format!("Failed: {message}"),
        }
    }

    pub fn slug(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Failed(_) => "failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub run_id: String,
    pub role: String,
    pub provider: String,
    pub model: String,
    pub task: String,
    pub files: Vec<String>,
    pub status: Status,
}

impl Agent {
    pub fn from_view(view: &SubagentView) -> Self {
        let status = match view.view.outcome() {
            None => Status::Running,
            Some(CloseReason::Completed { .. }) => Status::Finished,
            Some(CloseReason::Cancelled) => Status::Stopped,
            Some(CloseReason::Failed { error }) => Status::Failed(error.message.clone()),
        };
        Self {
            run_id: view.run_id.clone(),
            role: view.role.clone(),
            provider: view.provider.clone(),
            model: view.model.clone(),
            task: view.task.clone(),
            files: view.files.iter().cloned().collect(),
            status,
        }
    }

    pub fn running(&self) -> bool {
        self.status == Status::Running
    }

    pub fn model_label(&self) -> Option<String> {
        match (self.provider.is_empty(), self.model.is_empty()) {
            (true, true) => None,
            (false, true) => Some(self.provider.clone()),
            (true, false) => Some(self.model.clone()),
            (false, false) => Some(format!("{} / {}", self.provider, self.model)),
        }
    }

    pub fn files_label(&self) -> String {
        match self.files.len() {
            0 => "No files edited".to_owned(),
            1 => "1 file edited".to_owned(),
            count => format!("{count} files edited"),
        }
    }
}

pub fn arrange(agents: Vec<Agent>) -> Vec<Agent> {
    let mut seen = HashSet::new();
    let mut latest: Vec<Agent> = agents
        .into_iter()
        .rev()
        .filter(|agent| seen.insert(agent.run_id.clone()))
        .collect();
    latest.reverse();
    latest.sort_by_key(|agent| !agent.running());
    latest
}

pub fn running_count(agents: &[Agent]) -> usize {
    agents.iter().filter(|agent| agent.running()).count()
}

pub fn count_label(agents: &[Agent]) -> String {
    let running = running_count(agents);
    match (running, agents.len()) {
        (0, 0) => "No subagents".to_owned(),
        (0, _) => "No subagents running".to_owned(),
        (1, _) => "1 subagent running".to_owned(),
        (count, _) => format!("{count} subagents running"),
    }
}

pub fn count_change(previous: usize, current: usize, agents: &[Agent]) -> Option<String> {
    (previous != current).then(|| count_label(agents))
}

#[cfg(test)]
mod tests {
    use bh_types::ipc::{CloseReason, StreamFrame, UiEvent};

    use super::{Agent, Status, arrange, count_change, count_label, running_count};
    use crate::logic::reducer::TurnView;

    fn agent(run_id: &str, status: Status) -> Agent {
        Agent {
            run_id: run_id.to_owned(),
            role: "reviewer".to_owned(),
            provider: String::new(),
            model: String::new(),
            task: String::new(),
            files: Vec::new(),
            status,
        }
    }

    #[test]
    fn running_agents_come_first_and_keep_their_order() {
        let arranged = arrange(vec![
            agent("a", Status::Finished),
            agent("b", Status::Running),
            agent("c", Status::Stopped),
            agent("d", Status::Running),
        ]);
        let ids: Vec<&str> = arranged.iter().map(|agent| agent.run_id.as_str()).collect();
        assert_eq!(ids, ["b", "d", "a", "c"]);
    }

    #[test]
    fn a_repeated_run_keeps_only_its_latest_state() {
        let arranged = arrange(vec![
            agent("a", Status::Running),
            agent("b", Status::Running),
            agent("a", Status::Finished),
        ]);
        assert_eq!(arranged.len(), 2);
        assert_eq!(arranged[0].run_id, "b");
        assert_eq!(arranged[1].status, Status::Finished);
    }

    #[test]
    fn the_count_label_handles_none_one_and_many() {
        assert_eq!(count_label(&[]), "No subagents");
        assert_eq!(
            count_label(&[agent("a", Status::Finished)]),
            "No subagents running"
        );
        assert_eq!(
            count_label(&[agent("a", Status::Running), agent("b", Status::Finished)]),
            "1 subagent running"
        );
        let three = ["a", "b", "c"].map(|id| agent(id, Status::Running));
        assert_eq!(running_count(&three), 3);
        assert_eq!(count_label(&three), "3 subagents running");
    }

    #[test]
    fn only_a_changed_count_is_announced() {
        let agents = [agent("a", Status::Running)];
        assert_eq!(
            count_change(0, 1, &agents).as_deref(),
            Some("1 subagent running")
        );
        assert_eq!(count_change(1, 1, &agents), None);
    }

    #[test]
    fn model_and_file_labels_describe_what_is_known() {
        let mut known = agent("a", Status::Running);
        assert_eq!(known.model_label(), None);
        known.provider = "anthropic".to_owned();
        assert_eq!(known.model_label().as_deref(), Some("anthropic"));
        known.model = "sonnet".to_owned();
        assert_eq!(known.model_label().as_deref(), Some("anthropic / sonnet"));
        assert_eq!(known.files_label(), "No files edited");
        known.files = vec!["a.rs".to_owned()];
        assert_eq!(known.files_label(), "1 file edited");
        known.files.push("b.rs".to_owned());
        assert_eq!(known.files_label(), "2 files edited");
    }

    fn child_frame(event: UiEvent) -> StreamFrame {
        StreamFrame::Batch {
            events: vec![event],
        }
    }

    #[test]
    fn an_agent_is_read_from_the_turn_and_follows_its_outcome() {
        let mut turn = TurnView::default();
        turn.apply(child_frame(UiEvent::SubagentStarted {
            run_id: "run-1".to_owned(),
            parent_call_id: "call-1".to_owned(),
            role: "tester".to_owned(),
            provider: "openai".to_owned(),
            model: "gpt".to_owned(),
            task: "Run the suite".to_owned(),
        }));
        let running: Vec<Agent> = turn.all_subagents().map(Agent::from_view).collect();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].status, Status::Running);
        assert_eq!(running[0].task, "Run the suite");
        turn.apply(child_frame(UiEvent::Subagent {
            run_id: "run-1".to_owned(),
            parent_call_id: "call-1".to_owned(),
            role: "tester".to_owned(),
            frame: Box::new(StreamFrame::Closed {
                reason: CloseReason::Cancelled,
            }),
        }));
        let stopped: Vec<Agent> = turn.all_subagents().map(Agent::from_view).collect();
        assert_eq!(stopped[0].status, Status::Stopped);
        assert_eq!(stopped[0].status.slug(), "stopped");
    }
}
