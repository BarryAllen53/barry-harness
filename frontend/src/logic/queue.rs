use bh_types::ipc::Attachment;

#[derive(Clone, Debug, PartialEq)]
pub struct QueuedMessage {
    pub id: u64,
    pub text: String,
    pub attachments: Vec<Attachment>,
}
