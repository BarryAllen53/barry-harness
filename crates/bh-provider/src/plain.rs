use bh_types::{ContentBlock, Message, Role, SystemPrompt};

pub fn plain_system(system: &SystemPrompt) -> String {
    system
        .segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn message_text(message: &Message) -> String {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn plain_transcript(messages: &[Message]) -> String {
    let turns: Vec<(&'static str, String)> = messages
        .iter()
        .map(|message| {
            let role = match message.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            (role, message_text(message))
        })
        .filter(|(_, text)| !text.trim().is_empty())
        .collect();
    match turns.as_slice() {
        [] => String::new(),
        [("user", only)] => only.clone(),
        _ => {
            let mut text = String::from("Conversation so far:\n\n");
            for (role, body) in &turns {
                text.push_str("<turn role=\"");
                text.push_str(role);
                text.push_str("\">\n");
                text.push_str(body);
                text.push_str("\n</turn>\n\n");
            }
            text.push_str("Reply to the last user turn as the assistant. Do not write a turn tag.");
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{
        ContentBlock, Message, Role, Stability, SystemPrompt, SystemSegment, TextBlock,
    };

    use super::{plain_system, plain_transcript};

    fn message(role: Role, text: &str) -> Message {
        Message {
            role,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            origin: None,
        }
    }

    #[test]
    fn a_single_user_message_is_sent_as_it_is() {
        assert_eq!(plain_transcript(&[message(Role::User, "hello")]), "hello");
    }

    #[test]
    fn a_longer_conversation_is_sent_as_tagged_turns() {
        let text = plain_transcript(&[
            message(Role::User, "one"),
            message(Role::Assistant, "two"),
            message(Role::User, "three"),
        ]);
        assert!(text.contains("<turn role=\"user\">\none\n</turn>"));
        assert!(text.contains("<turn role=\"assistant\">\ntwo\n</turn>"));
        assert!(text.ends_with("Do not write a turn tag."));
    }

    #[test]
    fn the_system_segments_are_joined_with_a_blank_line() {
        let system = SystemPrompt {
            segments: vec![
                SystemSegment {
                    text: "one".to_owned(),
                    stability: Stability::Static,
                },
                SystemSegment {
                    text: "two".to_owned(),
                    stability: Stability::Session,
                },
            ],
        };
        assert_eq!(plain_system(&system), "one\n\ntwo");
    }
}
