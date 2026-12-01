#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskKind {
    QuickFix,
    Feature,
    Research,
    Docs,
    Release,
}

impl TaskKind {
    pub const fn name(self) -> &'static str {
        match self {
            TaskKind::QuickFix => "quick-fix",
            TaskKind::Feature => "feature",
            TaskKind::Research => "research",
            TaskKind::Docs => "docs",
            TaskKind::Release => "release",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "quick-fix" | "quickfix" => Some(TaskKind::QuickFix),
            "feature" => Some(TaskKind::Feature),
            "research" => Some(TaskKind::Research),
            "docs" => Some(TaskKind::Docs),
            "release" => Some(TaskKind::Release),
            _ => None,
        }
    }
}

const DOCS_HINTS: [&str; 8] = [
    "docs",
    "documentation",
    "readme",
    "changelog",
    "doküman",
    "döküman",
    "belge",
    "açıkla",
];

const RELEASE_HINTS: [&str; 7] = [
    "release",
    "publish",
    "version bump",
    "sürüm",
    "yayınla",
    "etiketle",
    "paketle",
];

const FIX_HINTS: [&str; 15] = [
    "fix",
    "bug",
    "broken",
    "error",
    "crash",
    "fails",
    "fail",
    "why does",
    "hata",
    "düzelt",
    "çalışmıyor",
    "bozuk",
    "çöktü",
    "kırıldı",
    "patladı",
];

const RESEARCH_HINTS: [&str; 9] = [
    "research",
    "compare",
    "investigate",
    "explain",
    "araştır",
    "karşılaştır",
    "incele",
    "anlat",
    "analiz",
];

const FEATURE_HINTS: [&str; 11] = [
    "add",
    "implement",
    "build",
    "create",
    "refactor",
    "feature",
    "ekle",
    "oluştur",
    "tasarla",
    "geliştir",
    "yaz",
];

const TABLE: [(TaskKind, &[&str]); 5] = [
    (TaskKind::Release, &RELEASE_HINTS),
    (TaskKind::Docs, &DOCS_HINTS),
    (TaskKind::Feature, &FEATURE_HINTS),
    (TaskKind::QuickFix, &FIX_HINTS),
    (TaskKind::Research, &RESEARCH_HINTS),
];

pub fn classify(message: &str) -> Option<TaskKind> {
    let lower = message.to_lowercase();
    let mut top = 0;
    let mut best = None;
    for (kind, hints) in &TABLE {
        let score = hits(&lower, hints);
        if score > top {
            top = score;
            best = Some(kind);
        }
    }
    best.copied()
}

fn hits(lower: &str, hints: &[&str]) -> usize {
    hints.iter().filter(|hint| has_word(lower, hint)).count()
}

fn has_word(lower: &str, hint: &str) -> bool {
    let mut from = 0;
    while let Some(found) = lower[from..].find(hint) {
        let start = from + found;
        let end = start + hint.len();
        let before = lower[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric());
        let after = lower[end..]
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_alphanumeric());
        if before && after {
            return true;
        }
        from = end;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::classify;
    use crate::classifier::TaskKind;

    #[test]
    fn a_fix_hint_routes_to_a_quick_fix() {
        assert_eq!(
            classify("fix the crash on startup"),
            Some(TaskKind::QuickFix)
        );
        assert_eq!(classify("bu hatayı düzelt"), Some(TaskKind::QuickFix));
    }

    #[test]
    fn a_feature_beats_a_quick_fix_on_a_tie() {
        assert_eq!(
            classify("add error handling to the parser"),
            Some(TaskKind::Feature)
        );
        assert_eq!(classify("fix the crash"), Some(TaskKind::QuickFix));
    }

    #[test]
    fn a_message_without_any_hint_is_plain_chat() {
        assert_eq!(classify("hey"), None);
        assert_eq!(classify("thanks, looks good"), None);
        assert_eq!(classify(""), None);
        assert_eq!(classify("continue"), None);
    }

    #[test]
    fn research_and_release_and_docs_are_recognized() {
        assert_eq!(classify("bu konuyu araştır"), Some(TaskKind::Research));
        assert_eq!(classify("release the new version"), Some(TaskKind::Release));
        assert_eq!(classify("write the docs"), Some(TaskKind::Docs));
        assert_eq!(classify("sürüm notlarını çıkar"), Some(TaskKind::Release));
    }

    #[test]
    fn a_kind_name_round_trips_through_parse() {
        for kind in [
            TaskKind::QuickFix,
            TaskKind::Feature,
            TaskKind::Research,
            TaskKind::Docs,
            TaskKind::Release,
        ] {
            assert_eq!(TaskKind::parse(kind.name()), Some(kind));
        }
    }

    #[test]
    fn a_hint_inside_a_word_is_ignored() {
        assert_eq!(classify("the address field is wrong"), None);
        assert_eq!(classify("a prefix parser handles it"), None);
        assert_eq!(
            classify("add a --verbose flag to build"),
            Some(TaskKind::Feature)
        );
    }
}
