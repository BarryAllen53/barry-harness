const MAX_CHARS: usize = 30_000;
const HEAD_CHARS: usize = 10_000;
const TAIL_CHARS: usize = 20_000;

pub(crate) fn middle(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_CHARS {
        return text.to_owned();
    }
    let head: String = text.chars().take(HEAD_CHARS).collect();
    let tail: String = text.chars().skip(total - TAIL_CHARS).collect();
    let omitted = total - HEAD_CHARS - TAIL_CHARS;
    format!("{head}\n[{omitted} characters omitted from the middle of the output]\n{tail}")
}

#[cfg(test)]
mod tests {
    use super::middle;

    #[test]
    fn the_start_and_the_end_of_a_long_output_are_kept() {
        let text = format!(
            "first line\n{}\nerror: the build failed",
            "x".repeat(45_000)
        );
        let kept = middle(&text);
        assert!(kept.starts_with("first line"));
        assert!(kept.ends_with("error: the build failed"));
        assert!(kept.contains("characters omitted from the middle"));
    }

    #[test]
    fn short_output_is_unchanged() {
        assert_eq!(middle("error: small"), "error: small");
    }
}
