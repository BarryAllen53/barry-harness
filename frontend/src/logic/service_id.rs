const MAX_BASE_LEN: usize = 34;

pub fn service_id(name: &str, taken: &[String]) -> String {
    let mut slug = String::new();
    for character in name.trim().chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let cut: String = slug.chars().take(MAX_BASE_LEN).collect();
    let base = match cut.trim_end_matches('-') {
        "" => "service".to_owned(),
        trimmed => trimmed.to_owned(),
    };
    if !taken.contains(&base) {
        return base;
    }
    (2..=taken.len() + 2)
        .map(|number| format!("{base}-{number}"))
        .find(|candidate| !taken.contains(candidate))
        .unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::service_id;

    fn taken(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_name_becomes_a_lowercase_dashed_id() {
        assert_eq!(service_id("My Service", &[]), "my-service");
        assert_eq!(service_id("  Acme AI (EU)!  ", &[]), "acme-ai-eu");
        assert_eq!(service_id("Çiçek API", &[]), "i-ek-api");
    }

    #[test]
    fn a_name_with_no_letters_or_digits_still_gets_an_id() {
        assert_eq!(service_id("", &[]), "service");
        assert_eq!(service_id("***", &[]), "service");
    }

    #[test]
    fn an_id_already_in_use_gets_a_number() {
        assert_eq!(
            service_id("Refuseless", &taken(&["refuseless"])),
            "refuseless-2"
        );
        assert_eq!(
            service_id("Refuseless", &taken(&["refuseless", "refuseless-2"])),
            "refuseless-3"
        );
    }

    #[test]
    fn a_long_name_fits_the_id_limit_with_room_for_a_number() {
        let id = service_id(&"a".repeat(80), &taken(&[&"a".repeat(34)]));
        assert_eq!(id, format!("{}-2", "a".repeat(34)));
        assert!(id.len() <= 40);
    }
}
