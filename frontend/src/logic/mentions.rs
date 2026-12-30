#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub start: usize,
    pub end: usize,
    pub query: String,
}

fn byte_at(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, symbol) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += symbol.len_utf16();
    }
    text.len()
}

pub fn mention_at(text: &str, caret_utf16: usize) -> Option<Mention> {
    let end = byte_at(text, caret_utf16);
    let before = &text[..end];
    let start = before.rfind(char::is_whitespace).map_or(0, |index| {
        index + before[index..].chars().next().map_or(1, char::len_utf8)
    });
    let query = before[start..].strip_prefix('@')?;
    (!query.contains(['@', '"'])).then(|| Mention {
        start,
        end,
        query: query.to_owned(),
    })
}

pub fn insert(text: &str, mention: &Mention, path: &str) -> (String, usize) {
    let name = if path.contains(char::is_whitespace) {
        format!("@\"{path}\" ")
    } else {
        format!("@{path} ")
    };
    let rest = text[mention.end..].trim_start_matches(' ');
    let head = format!("{}{name}", &text[..mention.start]);
    let caret = head.encode_utf16().count();
    (format!("{head}{rest}"), caret)
}

#[cfg(test)]
mod tests {
    use super::{insert, mention_at};

    #[test]
    fn a_mention_is_the_word_before_the_caret() {
        let text = "\u{1f600} look at @src/ap please";
        let caret = "\u{1f600} look at @src/ap".encode_utf16().count();
        let mention = mention_at(text, caret).unwrap();
        assert_eq!(mention.query, "src/ap");
        let (next, caret) = insert(text, &mention, "src/app.rs");
        assert_eq!(next, "\u{1f600} look at @src/app.rs please");
        assert_eq!(
            caret,
            "\u{1f600} look at @src/app.rs ".encode_utf16().count()
        );
    }

    #[test]
    fn mail_addresses_and_finished_mentions_are_left_alone() {
        assert_eq!(mention_at("write me@example.com", 20), None);
        assert_eq!(mention_at("@a.rs next", 10), None);
        assert_eq!(mention_at("plain", 5), None);
        assert_eq!(mention_at("@", 1).unwrap().query, "");
    }

    #[test]
    fn a_path_with_spaces_is_quoted() {
        let mention = mention_at("@my", 3).unwrap();
        assert_eq!(
            insert("@my", &mention, "my file.txt").0,
            "@\"my file.txt\" "
        );
    }
}
