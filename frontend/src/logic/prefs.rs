use std::collections::HashMap;

use leptos::prelude::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

const VIEW_KEY: &str = "barry.view";
const DRAFTS_KEY: &str = "barry.drafts";
const PROMPTS_KEY: &str = "barry.prompts";
const MAX_DRAFTS: usize = 50;
const MAX_DRAFT_BYTES: usize = 100_000;
const PROMPT_NAME_CHARS: usize = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Width {
    #[default]
    Normal,
    Wide,
    Full,
}

impl Width {
    pub const ALL: [(Self, &str, &str); 3] = [
        (Self::Normal, "normal", "Normal"),
        (Self::Wide, "wide", "Wide"),
        (Self::Full, "full", "Full"),
    ];

    pub fn value(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(width, _, _)| *width == self)
            .map_or("normal", |(_, value, _)| value)
    }

    pub fn from_value(value: &str) -> Self {
        Self::ALL
            .iter()
            .find(|(_, known, _)| *known == value)
            .map_or(Self::Normal, |(width, _, _)| *width)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSort {
    #[default]
    Recent,
    Created,
    Name,
    Folder,
}

impl SessionSort {
    pub fn from_value(value: &str) -> Self {
        match value {
            "created" => Self::Created,
            "name" => Self::Name,
            "folder" => Self::Folder,
            _ => Self::Recent,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools)]
pub struct View {
    pub width: Width,
    pub sort: SessionSort,
    pub keep_work_open: bool,
    pub wrap_code: bool,
    pub send_with_ctrl: bool,
    pub read_replies: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPrompt {
    pub name: String,
    pub text: String,
}

impl SavedPrompt {
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        let line = text.lines().next()?;
        let mut name: String = line.chars().take(PROMPT_NAME_CHARS).collect();
        if line.chars().count() > PROMPT_NAME_CHARS {
            name.push('\u{2026}');
        }
        Some(Self {
            name,
            text: text.to_owned(),
        })
    }
}

fn storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

fn load<T: DeserializeOwned + Default>(key: &str) -> T {
    storage()
        .and_then(|storage| storage.get_item(key).ok().flatten())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(key: &str, value: &impl Serialize) {
    let Ok(text) = serde_json::to_string(value) else {
        return;
    };
    if let Some(Err(error)) = storage().map(|storage| storage.set_item(key, &text)) {
        report_warn!("{key} could not be saved: {error:?}");
    }
}

pub fn load_view() -> RwSignal<View> {
    let view = RwSignal::new(load::<View>(VIEW_KEY));
    Effect::new(move |previous: Option<View>| {
        let current = view.get();
        if previous.is_some_and(|previous| previous != current) {
            save(VIEW_KEY, &current);
        }
        current
    });
    provide_context(view);
    view
}

pub fn view() -> RwSignal<View> {
    expect_context::<RwSignal<View>>()
}

pub fn load_prompts() -> Vec<SavedPrompt> {
    load(PROMPTS_KEY)
}

pub fn save_prompts(prompts: &[SavedPrompt]) {
    save(PROMPTS_KEY, &prompts);
}

pub fn load_drafts() -> HashMap<String, String> {
    load(DRAFTS_KEY)
}

fn kept_drafts(drafts: &HashMap<String, String>) -> HashMap<&str, &str> {
    drafts
        .iter()
        .filter(|(session, text)| {
            !session.is_empty() && !text.trim().is_empty() && text.len() <= MAX_DRAFT_BYTES
        })
        .take(MAX_DRAFTS)
        .map(|(session, text)| (session.as_str(), text.as_str()))
        .collect()
}

pub fn save_drafts(drafts: &HashMap<String, String>) {
    save(DRAFTS_KEY, &kept_drafts(drafts));
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{SavedPrompt, View, Width, kept_drafts};

    #[test]
    fn a_saved_prompt_is_named_after_its_first_line() {
        let prompt = SavedPrompt::new("  Review this\nand be strict ").unwrap();
        assert_eq!(prompt.name, "Review this");
        assert_eq!(prompt.text, "Review this\nand be strict");
        assert_eq!(SavedPrompt::new("  \n "), None);
        let long = SavedPrompt::new(&"a".repeat(60)).unwrap();
        assert_eq!(long.name.chars().count(), 41);
    }

    #[test]
    fn old_and_partial_view_choices_still_load() {
        let view: View = serde_json::from_str(r#"{"width":"wide","gone":1}"#).unwrap();
        assert_eq!(view.width, Width::Wide);
        assert!(!view.wrap_code);
        assert_eq!(Width::from_value(Width::Full.value()), Width::Full);
    }

    #[test]
    fn empty_and_huge_drafts_are_not_kept() {
        let drafts: HashMap<String, String> = [
            ("a".to_owned(), "keep".to_owned()),
            ("b".to_owned(), "  ".to_owned()),
            ("c".to_owned(), "x".repeat(200_000)),
            (String::new(), "no conversation".to_owned()),
        ]
        .into();
        assert_eq!(kept_drafts(&drafts), HashMap::from([("a", "keep")]));
    }
}
