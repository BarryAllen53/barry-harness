use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::{JsCast, closure::Closure};

const MAX_PART_CHARS: usize = 220;
const VOICE_RETRY: Duration = Duration::from_millis(100);
const VOICE_TRIES: u8 = 20;

const LETTERS: [(&str, &str); 6] = [
    ("tr", "ğışĞİŞ"),
    ("de", "äßÄ"),
    ("es", "ñ¿¡Ñ"),
    ("pl", "łąęśżźŁ"),
    ("pt", "ãõÃÕ"),
    ("fr", "èêœàùÈÊ"),
];

const WORDS: [(&str, &[&str]); 7] = [
    (
        "en",
        &[
            "the", "and", "is", "are", "to", "of", "in", "it", "that", "this", "with", "for",
            "was", "you",
        ],
    ),
    (
        "tr",
        &[
            "ve", "bir", "bu", "ile", "da", "de", "ama", "var", "yok", "daha", "olarak", "gibi",
            "tamam", "sonra",
        ],
    ),
    (
        "de",
        &[
            "der", "die", "das", "und", "ist", "nicht", "ein", "eine", "mit", "auf", "wurde",
            "sind",
        ],
    ),
    (
        "es",
        &[
            "el", "los", "las", "y", "que", "una", "por", "con", "para", "del", "se", "es",
        ],
    ),
    (
        "fr",
        &[
            "le", "les", "et", "est", "une", "des", "dans", "pour", "pas", "du", "sur", "sont",
        ],
    ),
    (
        "pt",
        &[
            "os", "um", "uma", "em", "do", "dos", "foi", "com", "para", "que", "mais", "agora",
        ],
    ),
    (
        "pl",
        &[
            "i", "w", "na", "nie", "jest", "do", "to", "z", "oraz", "dla", "od", "jak",
        ],
    ),
];

fn by_words(text: &str) -> &'static str {
    let text = text.to_lowercase();
    let words: Vec<&str> = text
        .split(|symbol: char| !symbol.is_alphabetic())
        .filter(|word| !word.is_empty())
        .collect();
    let mut best = ("en", 1);
    for (language, common) in WORDS {
        let found = words.iter().filter(|word| common.contains(word)).count();
        if found > best.1 {
            best = (language, found);
        }
    }
    best.0
}

fn language_name(language: &str) -> &'static str {
    match language {
        "tr" => "Turkish",
        "de" => "German",
        "es" => "Spanish",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "fr" => "French",
        "ru" => "Russian",
        "ar" => "Arabic",
        "ja" => "Japanese",
        "ko" => "Korean",
        "zh" => "Chinese",
        _ => "English",
    }
}

fn script(symbol: char) -> Option<&'static str> {
    match u32::from(symbol) {
        0x0400..=0x04FF => Some("ru"),
        0x0600..=0x06FF => Some("ar"),
        0x3040..=0x30FF => Some("ja"),
        0xAC00..=0xD7AF => Some("ko"),
        0x4E00..=0x9FFF => Some("zh"),
        _ => None,
    }
}

pub fn language(text: &str) -> &'static str {
    let letters = text.chars().filter(|symbol| symbol.is_alphabetic()).count();
    for wanted in ["ja", "ko", "zh", "ru", "ar"] {
        let found = text
            .chars()
            .filter(|symbol| script(*symbol) == Some(wanted))
            .count();
        if found * 5 > letters {
            return wanted;
        }
    }
    LETTERS
        .iter()
        .map(|(language, marks)| {
            let found = text
                .chars()
                .filter(|symbol| marks.contains(*symbol))
                .count();
            (found, *language)
        })
        .filter(|(found, _)| found * 100 >= letters)
        .max_by_key(|(found, _)| *found)
        .filter(|(found, _)| *found > 0)
        .map_or_else(|| by_words(text), |(_, language)| language)
}

fn without_links(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some((label, tail)) = after.split_once("](") else {
            break;
        };
        let Some((_, tail)) = tail.split_once(')') else {
            break;
        };
        out.push_str(rest[..open].trim_end_matches('!'));
        out.push_str(label);
        rest = tail;
    }
    out.push_str(rest);
    out
}

pub fn spoken(markdown: &str) -> String {
    let mut lines = Vec::new();
    let mut in_code = false;
    for line in markdown.lines() {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        let rule = line
            .chars()
            .all(|symbol| matches!(symbol, '-' | '|' | ':' | ' ' | '*' | '_' | '='));
        if in_code || rule {
            continue;
        }
        let line = line.trim_start_matches(['#', '>', '-', '*', '+', ' ', '|']);
        let line: String = without_links(line)
            .replace("**", "")
            .replace("__", "")
            .chars()
            .filter(|symbol| !matches!(symbol, '`' | '*'))
            .map(|symbol| if symbol == '|' { ',' } else { symbol })
            .collect();
        let line = line.trim().trim_end_matches(',').trim().to_owned();
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub fn parts(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for line in text.lines() {
        let mut part = String::new();
        for word in line.split_whitespace() {
            let length = part.chars().count();
            let ended = part.ends_with(['.', '!', '?', ';', ':', '\u{3002}']);
            if length > 0
                && (length + word.chars().count() >= MAX_PART_CHARS || ended && length > 60)
            {
                parts.push(std::mem::take(&mut part));
            }
            if !part.is_empty() {
                part.push(' ');
            }
            part.push_str(word);
        }
        if !part.is_empty() {
            parts.push(part);
        }
    }
    parts
}

fn speaks(tag: &str, language: &str) -> bool {
    tag.split(['-', '_'])
        .next()
        .is_some_and(|primary| primary.eq_ignore_ascii_case(language))
}

fn voice(voices: &js_sys::Array, language: &str) -> Option<web_sys::SpeechSynthesisVoice> {
    let mut best: Option<((bool, bool), web_sys::SpeechSynthesisVoice)> = None;
    for voice in voices.iter() {
        let voice: web_sys::SpeechSynthesisVoice = voice.unchecked_into();
        if !speaks(&voice.lang(), language) {
            continue;
        }
        let rank = (voice.name().contains("Microsoft"), voice.local_service());
        if best.as_ref().is_none_or(|(known, _)| rank > *known) {
            best = Some((rank, voice));
        }
    }
    best.map(|(_, voice)| voice)
}

#[derive(Clone, Copy)]
pub struct Reader {
    current: RwSignal<Option<u64>>,
    missing: RwSignal<Option<(u64, &'static str)>>,
    run: StoredValue<u64>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            current: RwSignal::new(None),
            missing: RwSignal::new(None),
            run: StoredValue::new(0),
        }
    }

    pub fn reading(self, id: u64) -> bool {
        self.current.get() == Some(id)
    }

    pub fn problem(self, id: u64) -> Option<String> {
        let (_, language) = self.missing.get().filter(|(entry, _)| *entry == id)?;
        let name = language_name(language);
        Some(format!(
            "No {name} voice is installed. Add one in Windows Settings > Time & language > Speech."
        ))
    }

    pub fn stop(self) {
        self.missing.set(None);
        self.run.update_value(|run| *run += 1);
        self.current.set(None);
        if let Ok(synthesis) = window().speech_synthesis() {
            synthesis.cancel();
        }
    }

    pub fn toggle(self, id: u64, markdown: &str) {
        if self.current.get_untracked() == Some(id) {
            self.stop();
        } else {
            self.read(id, markdown);
        }
    }

    pub fn read(self, id: u64, markdown: &str) {
        self.stop();
        let text = spoken(markdown);
        if text.is_empty() {
            return;
        }
        self.current.set(Some(id));
        self.start(id, text, self.run.get_value(), 0);
    }

    fn start(self, id: u64, text: String, run: u64, tries: u8) {
        if self.run.try_get_value() != Some(run) {
            return;
        }
        let Ok(synthesis) = window().speech_synthesis() else {
            self.current.set(None);
            return;
        };
        let voices = synthesis.get_voices();
        if voices.length() == 0 && tries < VOICE_TRIES {
            set_timeout(move || self.start(id, text, run, tries + 1), VOICE_RETRY);
            return;
        }
        let language = language(&text);
        let voice = voice(&voices, language);
        if voice.is_none() && voices.length() > 0 {
            self.current.set(None);
            self.missing.set(Some((id, language)));
            return;
        }
        let tag = voice
            .as_ref()
            .map_or_else(|| language.to_owned(), web_sys::SpeechSynthesisVoice::lang);
        let parts = parts(&text);
        let last = parts.len();
        for (index, part) in parts.iter().enumerate() {
            let Ok(utterance) = web_sys::SpeechSynthesisUtterance::new_with_text(part) else {
                self.stop();
                return;
            };
            utterance.set_lang(&tag);
            utterance.set_voice(voice.as_ref());
            if index + 1 == last {
                let done = Closure::<dyn Fn()>::new(move || {
                    if self.run.try_get_value() == Some(run) {
                        self.current.set(None);
                    }
                })
                .into_js_value();
                utterance.set_onend(Some(done.unchecked_ref()));
                utterance.set_onerror(Some(done.unchecked_ref()));
            }
            synthesis.speak(&utterance);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{language, parts, speaks, spoken};

    #[test]
    fn markdown_is_read_as_plain_sentences() {
        let text = "## Done\n\n- **Fixed** the `parser` in [app.rs](src/app.rs)\n\n```rust\nfn main() {}\n```\n| a | b |\n|---|---|\n| 1 | 2 |\n![shot](x.png)";
        assert_eq!(
            spoken(text),
            "Done\nFixed the parser in app.rs\na , b\n1 , 2\nshot"
        );
    }

    #[test]
    fn the_language_is_guessed_from_the_letters() {
        assert_eq!(language("Testler geçti, artık çalışıyor."), "tr");
        assert_eq!(language("The tests pass now."), "en");
        assert_eq!(language("Все тесты прошли"), "ru");
        assert_eq!(language("テストが通りました"), "ja");
        assert_eq!(
            language("Les tests passent, voilà la première étape."),
            "fr"
        );
        assert_eq!(language(""), "en");
    }

    #[test]
    fn common_words_decide_when_the_letters_are_plain() {
        assert_eq!(
            language("Testler tamam ve build de temiz, sonra bir daha denedim."),
            "tr"
        );
        assert_eq!(language("Der Test ist fertig und die App startet."), "de");
        assert_eq!(language("All of the tests pass and it is ready."), "en");
    }

    #[test]
    fn a_voice_matches_by_its_primary_language() {
        assert!(speaks("tr-TR", "tr"));
        assert!(speaks("tr_TR", "tr"));
        assert!(!speaks("fil-PH", "fi"));
    }

    #[test]
    fn long_text_is_split_without_losing_words() {
        let text =
            "One short sentence that has some words in it, and then it ends here. ".repeat(20);
        let split = parts(&text);
        assert!(split.len() > 5);
        assert!(split.iter().all(|part| part.chars().count() <= 220));
        assert_eq!(split.join(" "), text.trim());
    }
}
