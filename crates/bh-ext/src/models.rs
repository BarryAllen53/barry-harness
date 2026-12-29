use std::path::{Path, PathBuf};

use crate::skills::normalize_name;

pub const FOLDER: &str = "models";
const MAX_MODEL_FILES: usize = 200;

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Words(Vec<String>),
    Numbers(Vec<String>),
}

fn parts(name: &str) -> Vec<Part> {
    let mut tokens: Vec<String> = Vec::new();
    let mut open = false;
    for symbol in name.chars().flat_map(char::to_lowercase) {
        if !symbol.is_alphanumeric() {
            open = false;
            continue;
        }
        match tokens.last_mut() {
            Some(last)
                if open
                    && last.ends_with(|c: char| c.is_ascii_digit()) == symbol.is_ascii_digit() =>
            {
                last.push(symbol);
            }
            _ => tokens.push(symbol.to_string()),
        }
        open = true;
    }
    let number = |token: &str| token.starts_with(|c: char| c.is_ascii_digit());
    let mut parts = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        if token == "v" && tokens.peek().is_some_and(|next| number(next)) {
            continue;
        }
        match (parts.last_mut(), number(&token)) {
            (Some(Part::Words(run)), false) | (Some(Part::Numbers(run)), true) => run.push(token),
            (_, true) => parts.push(Part::Numbers(vec![token])),
            (_, false) => parts.push(Part::Words(vec![token])),
        }
    }
    parts
}

fn holds(run: &[String], wanted: &str) -> bool {
    (0..run.len()).any(|start| {
        let mut rest = wanted;
        for token in &run[start..] {
            let Some(left) = rest.strip_prefix(token.as_str()) else {
                return false;
            };
            if left.is_empty() {
                return true;
            }
            rest = left;
        }
        false
    })
}

fn fits(wanted: &[Part], model: &[Part]) -> bool {
    let Some((first, rest)) = wanted.split_first() else {
        return true;
    };
    match first {
        Part::Words(words) => {
            let joined = words.concat();
            model.iter().enumerate().any(|(at, part)| {
                matches!(part, Part::Words(run) if holds(run, &joined))
                    && fits(rest, &model[at + 1..])
            })
        }
        Part::Numbers(numbers) => model
            .iter()
            .position(|part| matches!(part, Part::Numbers(_)))
            .is_some_and(|at| {
                matches!(&model[at], Part::Numbers(run) if run.starts_with(numbers))
                    && fits(rest, &model[at + 1..])
            }),
    }
}

pub fn matches(name: &str, model: &str) -> bool {
    let wanted = parts(name);
    matches!(wanted.first(), Some(Part::Words(_))) && fits(&wanted, &parts(model))
}

fn weight(name: &str) -> usize {
    parts(name)
        .iter()
        .map(|part| match part {
            Part::Words(run) | Part::Numbers(run) => run.iter().map(String::len).sum::<usize>(),
        })
        .sum()
}

pub fn file_name(model: &str) -> Option<String> {
    let name = model
        .split('.')
        .map(normalize_name)
        .collect::<Option<Vec<_>>>()?
        .join(".");
    matches!(parts(&name).first(), Some(Part::Words(_))).then(|| format!("{name}.md"))
}

pub fn files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "md"))
        .take(MAX_MODEL_FILES)
        .collect();
    files.sort();
    files
}

pub fn best(folder: &Path, model: &str) -> Option<PathBuf> {
    files(folder)
        .into_iter()
        .filter_map(|path| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            matches(&name, model).then(|| (weight(&name), path))
        })
        .max_by(|left, right| left.0.cmp(&right.0).then_with(|| right.1.cmp(&left.1)))
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::{best, file_name, matches};

    #[test]
    fn a_file_name_matches_the_models_it_names() {
        for (name, model) in [
            ("deepseek-4.1", "deepseek/deepseek-v4.1"),
            ("deep seek 4.1", "openrouter/deepseek/deepseek-v4.1-flash"),
            ("deepseek", "deepseek/deepseek-chat"),
            ("claude-opus-5.6", "anthropic/claude-opus-5-6-20261101"),
            ("opus", "anthropic/claude-opus-5-6"),
            ("gpt-5", "openai/gpt-5.1-codex"),
            ("gpt-5-mini", "openai/gpt-5-mini"),
            ("kimi-k2", "moonshot/kimi-k2-0905"),
            ("o3", "openai/o3-mini"),
            ("openai", "openai/gpt-5"),
        ] {
            assert!(matches(name, model), "{name} and {model}");
        }
        for (name, model) in [
            ("deepseek-4.1", "deepseek/deepseek-v4"),
            ("deepseek-4.1", "deepseek/deepseek-v4.10"),
            ("deepseek-4", "deepseek/deepseek-v3.4"),
            ("mini", "google/gemini-3-pro"),
            ("gpt-4", "openai/gpt-5.4"),
            ("4.1", "deepseek/deepseek-v4.1"),
            ("", "openai/gpt-5"),
        ] {
            assert!(!matches(name, model), "{name} and {model}");
        }
    }

    #[test]
    fn the_most_exact_file_wins() {
        let folder = std::env::temp_dir().join(format!("bh-ext-models-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in [
            "deepseek.md",
            "deepseek-4.1.md",
            "README.md",
            "deepseek-4.1.txt",
        ] {
            std::fs::write(folder.join(name), "x").unwrap();
        }
        let picked = |model: &str| {
            best(&folder, model)
                .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        };
        assert_eq!(picked("a/deepseek-v4.1").unwrap(), "deepseek-4.1.md");
        assert_eq!(picked("a/deepseek-v3").unwrap(), "deepseek.md");
        assert_eq!(picked("a/gpt-5"), None);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_model_name_becomes_a_safe_file_name() {
        assert_eq!(file_name("DeepSeek V4.1").unwrap(), "deepseek-v4.1.md");
        assert_eq!(file_name("openai/gpt-5.1").unwrap(), "openai-gpt-5.1.md");
        for bad in ["", "..", "../x", "4.1", "a..b"] {
            assert_eq!(file_name(bad), None, "{bad}");
        }
    }
}
