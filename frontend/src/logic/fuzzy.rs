pub fn score(label: &str, query: &str) -> Option<usize> {
    let label = label.to_lowercase();
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    if let Some(at) = label.find(&query) {
        let word = at == 0 || label[..at].ends_with(|symbol: char| !symbol.is_alphanumeric());
        return Some(if word { at } else { 100 + at });
    }
    let mut words = query.split_whitespace().peekable();
    if words.clone().nth(1).is_some() && words.all(|word| label.contains(word)) {
        return Some(500);
    }
    let mut wanted = query
        .chars()
        .filter(|symbol| !symbol.is_whitespace())
        .peekable();
    for symbol in label.chars() {
        wanted.next_if_eq(&symbol);
    }
    wanted.peek().is_none().then_some(1_000 + label.len())
}

pub fn ranked<T>(items: Vec<T>, query: &str, label: impl Fn(&T) -> &str) -> Vec<T> {
    let mut found: Vec<(usize, T)> = items
        .into_iter()
        .filter_map(|item| score(label(&item), query).map(|score| (score, item)))
        .collect();
    found.sort_by_key(|(score, _)| *score);
    found.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::{ranked, score};

    #[test]
    fn word_starts_beat_scattered_letters() {
        let labels = vec!["Reset everything", "Open settings", "Set width"];
        assert_eq!(
            ranked(labels, "set", |label| label),
            ["Set width", "Open settings", "Reset everything"]
        );
        assert!(score("Export as HTML", "exhtml").is_some());
        assert!(score("Export as HTML", "html export").is_some());
        assert_eq!(score("Export", "xyz"), None);
    }

    #[test]
    fn an_empty_query_keeps_the_given_order() {
        assert_eq!(ranked(vec!["b", "a"], " ", |label| label), ["b", "a"]);
    }
}
