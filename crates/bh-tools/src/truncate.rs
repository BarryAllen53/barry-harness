pub(crate) const MAX_CHARS: usize = 30_000;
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

#[must_use]
pub fn json_or_text(text: &str, limit: usize) -> (String, bool) {
    let total = text.chars().count();
    if total <= limit {
        return (text.to_owned(), false);
    }
    if serde_json::from_str::<serde_json::Value>(text).is_ok() {
        let mut keep = limit.saturating_sub(96);
        loop {
            let preview: String = text.chars().take(keep).collect();
            let value = serde_json::json!({
                "truncated": true,
                "original_characters": total,
                "preview": preview,
            });
            let rendered = serde_json::to_string(&value).unwrap_or_default();
            if rendered.chars().count() <= limit || keep == 0 {
                return (rendered, true);
            }
            keep = keep.saturating_mul(9) / 10;
        }
    }
    let mut excerpt: String = text.chars().take(limit.saturating_sub(20)).collect();
    excerpt.push_str("\n[... truncated ...]");
    (excerpt, true)
}

#[cfg(test)]
mod tests {
    use super::{json_or_text, middle};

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

    #[test]
    fn a_long_json_result_is_cut_into_valid_json() {
        let value = serde_json::json!({
            "nodes": (0..4000)
                .map(|index| serde_json::json!({ "id": index, "name": "node" }))
                .collect::<Vec<_>>()
        });
        let text = serde_json::to_string(&value).unwrap();
        let (excerpt, truncated) = json_or_text(&text, 600);
        assert!(truncated);
        assert!(excerpt.chars().count() <= 600);
        let parsed: serde_json::Value = serde_json::from_str(&excerpt).unwrap();
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["original_characters"], text.chars().count());
    }

    #[test]
    fn a_long_plain_result_is_cut_at_a_character_boundary() {
        let text = "ğ".repeat(1000);
        let (excerpt, truncated) = json_or_text(&text, 100);
        assert!(truncated);
        assert!(excerpt.chars().count() <= 100);
    }
}
