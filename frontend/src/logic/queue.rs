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

pub fn move_up(list: &mut [QueuedMessage], id: u64) {
    if let Some(index) = list.iter().position(|message| message.id == id)
        && index > 0
    {
        list.swap(index - 1, index);
    }
}

#[test]
fn a_queued_message_moves_up_one_place_at_a_time() {
    let mut list: Vec<QueuedMessage> = (1..=3)
        .map(|id| QueuedMessage {
            id,
            text: String::new(),
            attachments: Vec::new(),
        })
        .collect();
    for id in [3, 1, 9] {
        move_up(&mut list, id);
    }
    let order: Vec<u64> = list.iter().map(|message| message.id).collect();
    assert_eq!(order, [1, 3, 2]);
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
