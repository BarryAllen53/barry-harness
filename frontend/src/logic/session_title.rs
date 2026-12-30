use crate::ipc::SessionSummary;

pub fn title_for(sessions: &[SessionSummary], id: &str) -> Option<String> {
    sessions
        .iter()
        .find(|session| session.id == id)
        .map(|session| session.title.clone())
}

#[cfg(test)]
mod tests {
    use super::title_for;
    use crate::ipc::SessionSummary;

    fn summary(id: &str, title: &str) -> SessionSummary {
        SessionSummary {
            id: id.to_owned(),
            title: title.to_owned(),
            project: None,
            updated_at: 0,
            created_at: 0,
            message_count: 0,
            user_messages: 0,
            assistant_messages: 0,
            pinned: false,
            archived: false,
            folder: None,
            tags: Vec::new(),
        }
    }

    #[test]
    fn the_title_follows_the_latest_list_for_the_same_id() {
        let before = vec![summary("a", "New session"), summary("b", "Other")];
        let after = vec![summary("a", "Fix the parser"), summary("b", "Other")];
        assert_eq!(title_for(&before, "a").as_deref(), Some("New session"));
        assert_eq!(title_for(&after, "a").as_deref(), Some("Fix the parser"));
    }

    #[test]
    fn an_id_missing_from_the_list_has_no_title() {
        assert_eq!(title_for(&[summary("a", "One")], "z"), None);
        assert_eq!(title_for(&[], "a"), None);
    }
}
