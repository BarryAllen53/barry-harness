use std::borrow::Cow;

pub fn plain(text: &str) -> Cow<'_, str> {
    if !text.contains(['\u{1b}', '\r', '\u{8}']) {
        return Cow::Borrowed(text);
    }
    let mut lines = Vec::new();
    for line in without_codes(text).split('\n') {
        let line = line.trim_end_matches('\r');
        let shown = line.rsplit('\r').find(|part| !part.trim().is_empty());
        lines.push(shown.unwrap_or_default().to_owned());
    }
    Cow::Owned(lines.join("\n"))
}

fn without_codes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\u{1b}' => match letters.next() {
                Some('[') => {
                    for code in letters.by_ref() {
                        if ('@'..='~').contains(&code) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(code) = letters.next() {
                        if code == '\u{7}' {
                            break;
                        }
                        if code == '\u{1b}' {
                            letters.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                Some('(' | ')') => {
                    letters.next();
                }
                _ => {}
            },
            '\u{8}' => {
                if !out.ends_with('\n') {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn colours_titles_and_progress_bars_leave_only_the_final_text() {
        assert_eq!(plain("düz\nmetin"), "düz\nmetin");
        assert_eq!(plain("\u{1b}[32;1mPath\u{1b}[0m\r\nş\r\n"), "Path\nş\n");
        assert_eq!(plain("\u{1b}]0;title\u{7}a\u{1b}]8;;x\u{1b}\\b"), "ab");
        assert_eq!(plain(" 10%\r 50%\r100%\ndone"), "100%\ndone");
        assert_eq!(plain("50%\r\r\n"), "50%\n");
        assert_eq!(plain("abc\u{8}\u{8}d\u{1b}["), "ad");
    }
}
