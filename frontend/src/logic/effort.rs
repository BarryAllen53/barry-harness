use bh_types::Effort;

const LEVELS: [(Effort, &str); 7] = [
    (Effort::None, "Off"),
    (Effort::Minimal, "Minimal"),
    (Effort::Low, "Low"),
    (Effort::Medium, "Medium"),
    (Effort::High, "High"),
    (Effort::Xhigh, "Extra high"),
    (Effort::Max, "Max"),
];

const DEFAULT_ALLOWED: [Effort; 5] = [
    Effort::None,
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::Xhigh,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortChoice {
    pub options: Vec<(&'static str, &'static str)>,
    pub selected: &'static str,
}

fn supported(advertised: Option<&[String]>) -> Vec<Effort> {
    match advertised.filter(|list| !list.is_empty()) {
        Some(list) => list
            .iter()
            .filter_map(|name| Effort::from_name(name))
            .collect(),
        None => DEFAULT_ALLOWED.to_vec(),
    }
}

pub fn has_levels(advertised: Option<&[String]>) -> bool {
    advertised.is_some_and(|list| {
        list.iter()
            .any(|name| Effort::from_name(name).is_some())
    })
}

pub fn choose(stored: &str, advertised: Option<&[String]>) -> EffortChoice {
    let allowed = supported(advertised);
    let requested = Effort::from_name(stored).unwrap_or(Effort::None);
    let selected = requested.clamp_to(&allowed);
    EffortChoice {
        options: LEVELS
            .iter()
            .filter(|(level, _)| allowed.contains(level))
            .map(|(level, label)| (level.name(), *label))
            .collect(),
        selected: selected.name(),
    }
}

#[cfg(test)]
mod tests {
    use super::choose;

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_stored_level_stays_selected_when_the_model_list_updates() {
        let before = choose("high", Some(&list(&["none", "low", "medium", "high"])));
        let after = choose(
            "high",
            Some(&list(&["none", "low", "medium", "high", "xhigh"])),
        );
        assert_eq!(before.selected, "high");
        assert_eq!(after.selected, "high");
        assert_eq!(choose("high", None).selected, "high");
    }

    #[test]
    fn the_options_are_exactly_what_the_model_advertises() {
        let choice = choose("max", Some(&list(&["low", "high", "max"])));
        assert_eq!(
            choice.options,
            vec![("low", "Low"), ("high", "High"), ("max", "Max")]
        );
        assert_eq!(choice.selected, "max");
        let only = choose("low", Some(&list(&["max"])));
        assert_eq!(only.options, vec![("max", "Max")]);
        assert_eq!(only.selected, "max");
    }

    #[test]
    fn an_unsupported_level_falls_to_the_nearest_one_below() {
        let choice = choose("xhigh", Some(&list(&["none", "low", "medium", "high"])));
        assert_eq!(choice.selected, "high");
        let minimal = choose("minimal", Some(&list(&["medium", "high"])));
        assert_eq!(minimal.selected, "medium");
    }

    #[test]
    fn off_stays_off_when_the_model_allows_it() {
        assert_eq!(
            choose("none", Some(&list(&["none", "high"]))).selected,
            "none"
        );
    }

    #[test]
    fn a_choice_is_computed_from_the_stored_value_without_replacing_it() {
        let stored = "none";
        let without_off = choose(stored, Some(&list(&["max"])));
        assert_eq!(without_off.selected, "max");
        let with_off = choose(stored, Some(&list(&["none", "high"])));
        assert_eq!(with_off.selected, "none");
    }

    #[test]
    fn a_level_selector_is_hidden_without_an_advertised_model_list() {
        assert!(!super::has_levels(None));
        assert!(!super::has_levels(Some(&[])));
        assert!(!super::has_levels(Some(&list(&["unknown"]))));
        assert!(super::has_levels(Some(&list(&["low"]))));
    }
}
