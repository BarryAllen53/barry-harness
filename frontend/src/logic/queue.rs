use bh_types::ipc::Attachment;

#[derive(Clone, Debug, PartialEq)]
pub struct QueuedMessage {
    pub id: u64,
    pub text: String,
    pub attachments: Vec<Attachment>,
}

impl QueuedMessage {
    pub fn waits_for_next_turn(&self) -> bool {
        !self.attachments.is_empty() || self.text.trim_start().starts_with('/')
    }
}

#[test]
fn files_and_commands_wait_for_the_next_turn() {
    let message = |text: &str, attachments| QueuedMessage {
        id: 1,
        text: text.to_owned(),
        attachments,
    };
    assert!(!message("also fix the test", Vec::new()).waits_for_next_turn());
    assert!(message("/review src", Vec::new()).waits_for_next_turn());
    let file = Attachment::Path {
        path: "a.png".to_owned(),
    };
    assert!(message("look", vec![file]).waits_for_next_turn());
}
