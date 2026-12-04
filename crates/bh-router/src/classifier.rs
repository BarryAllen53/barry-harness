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

const DOCS_ONLY_HINTS: [&str; 8] = [
    "only docs",
    "docs only",
    "documentation only",
    "only documentation",
    "no code changes",
    "leave the code alone",
    "sadece doküman",
    "sadece dokümantasyon",
];

const DOCS_HINTS: [(&str, usize); 10] = [
    ("docs", 1),
    ("documentation", 1),
    ("readme", 1),
    ("changelog", 1),
    ("doküman", 1),
    ("döküman", 1),
    ("dokümanı", 1),
    ("dokümantasyon", 1),
    ("dokümantasyonu", 1),
    ("belge", 1),
];

const RELEASE_HINTS: [(&str, usize); 7] = [
    ("release", 2),
    ("publish", 2),
    ("version bump", 2),
    ("sürüm", 2),
    ("yayınla", 2),
    ("etiketle", 2),
    ("paketle", 2),
];

const FIX_HINTS: [(&str, usize); 15] = [
    ("fix", 1),
    ("bug", 1),
    ("broken", 1),
    ("error", 1),
    ("crash", 1),
    ("fails", 1),
    ("fail", 1),
    ("why does", 1),
    ("hata", 1),
    ("düzelt", 1),
    ("çalışmıyor", 1),
    ("bozuk", 1),
    ("çöktü", 1),
    ("kırıldı", 1),
    ("patladı", 1),
];

const RESEARCH_HINTS: [(&str, usize); 14] = [
    ("research", 1),
    ("compare", 1),
    ("investigate", 1),
    ("explain", 1),
    ("why", 1),
    ("how", 1),
    ("araştır", 1),
    ("karşılaştır", 1),
    ("incele", 1),
    ("anlat", 1),
    ("analiz", 1),
    ("nasıl", 1),
    ("neden", 1),
    ("açıkla", 1),
];

const FEATURE_HINTS: [(&str, usize); 19] = [
    ("add", 1),
    ("build", 1),
    ("create", 1),
    ("feature", 1),
    ("ekle", 1),
    ("oluştur", 1),
    ("tasarla", 1),
    ("geliştir", 1),
    ("yaz", 1),
    ("convert", 2),
    ("port", 2),
    ("migrate", 2),
    ("refactor", 2),
    ("implement", 2),
    ("dönüştür", 2),
    ("çevir", 2),
    ("taşı", 2),
    ("uyarla", 2),
    ("yeniden yaz", 2),
];

const TABLE: [(TaskKind, &[(&str, usize)]); 5] = [
    (TaskKind::Release, &RELEASE_HINTS),
    (TaskKind::Feature, &FEATURE_HINTS),
    (TaskKind::QuickFix, &FIX_HINTS),
    (TaskKind::Research, &RESEARCH_HINTS),
    (TaskKind::Docs, &DOCS_HINTS),
];

pub fn classify(message: &str) -> Option<TaskKind> {
    let lower = message.to_lowercase();
    if DOCS_ONLY_HINTS.iter().any(|hint| has_word(&lower, hint)) {
        return Some(TaskKind::Docs);
    }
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

fn hits(lower: &str, hints: &[(&str, usize)]) -> usize {
    hints
        .iter()
        .filter(|(hint, _)| has_word(lower, hint))
        .map(|(_, weight)| weight)
        .sum()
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
    fn a_conversion_request_is_a_feature_even_when_docs_are_mentioned() {
        assert_eq!(
            classify("Map sistemi ve sound system'ı NVGT'ye dönüştür"),
            Some(TaskKind::Feature)
        );
        assert_eq!(
            classify("convert the map system to NVGT and update the docs"),
            Some(TaskKind::Feature)
        );
    }

    #[test]
    fn explicit_documentation_work_stays_docs() {
        assert_eq!(classify("dokümantasyonu güncelle"), Some(TaskKind::Docs));
        assert_eq!(classify("readme'yi güncelle"), Some(TaskKind::Docs));
        assert_eq!(
            classify("only update the docs and leave the code alone"),
            Some(TaskKind::Docs)
        );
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
