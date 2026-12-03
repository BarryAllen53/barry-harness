pub fn tail(text: &str, lines: usize) -> String {
    if lines == 0 {
        return String::new();
    }
    let body = text
        .strip_suffix('\n')
        .map_or(text, |rest| rest.strip_suffix('\r').unwrap_or(rest));
    let mut start = body.len();
    for _ in 0..lines {
        match body[..start].rfind('\n') {
            Some(newline) => start = newline,
            None => return text.to_owned(),
        }
    }
    body[start + 1..].lines().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::tail;

    fn numbered(count: usize) -> String {
        (1..=count)
            .map(|number| format!("line {number}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn short_output_is_returned_whole() {
        assert_eq!(tail("one\ntwo\n", 5), "one\ntwo\n");
        assert_eq!(tail("one\ntwo", 2), "one\ntwo");
        assert_eq!(tail("", 3), "");
    }

    #[test]
    fn zero_lines_keeps_nothing() {
        assert_eq!(tail("one\ntwo\n", 0), "");
        assert_eq!(tail("", 0), "");
    }

    #[test]
    fn long_output_keeps_only_the_last_lines() {
        assert_eq!(tail(&numbered(10), 3), "line 8\nline 9\nline 10");
        assert_eq!(
            tail(&format!("{}\n", numbered(10)), 3),
            "line 8\nline 9\nline 10"
        );
    }

    #[test]
    fn crlf_line_ends_are_normalised_in_the_kept_part() {
        assert_eq!(tail("a\r\nb\r\nc\r\nd\r\n", 2), "c\nd");
    }

    #[test]
    fn the_cut_matches_a_full_split_for_every_length() {
        let text = numbered(40);
        for lines in 1..45 {
            let all: Vec<&str> = text.lines().collect();
            let expected = if all.len() <= lines {
                text.clone()
            } else {
                all[all.len() - lines..].join("\n")
            };
            assert_eq!(tail(&text, lines), expected, "lines = {lines}");
        }
    }
}
