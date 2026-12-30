use leptos::prelude::*;
use wasm_bindgen::{JsCast, closure::Closure};

const MAX_PART_CHARS: usize = 220;

const LETTERS: [(&str, &str); 6] = [
    ("tr", "ğışĞİŞ"),
    ("de", "äßÄ"),
    ("es", "ñ¿¡Ñ"),
    ("pl", "łąęśżźŁ"),
    ("pt", "ãõÃÕ"),
    ("fr", "èêœàùÈÊ"),
];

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
        .map_or("en", |(_, language)| language)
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

fn voice(
    synthesis: &web_sys::SpeechSynthesis,
    language: &str,
) -> Option<web_sys::SpeechSynthesisVoice> {
    let mut fallback = None;
    for voice in synthesis.get_voices().iter() {
        let voice: web_sys::SpeechSynthesisVoice = voice.unchecked_into();
        if !voice.lang().to_lowercase().starts_with(language) {
            continue;
        }
        if voice.local_service() {
            return Some(voice);
        }
        fallback = Some(voice);
    }
    fallback
}

#[derive(Clone, Copy)]
pub struct Reader {
    current: RwSignal<Option<u64>>,
    run: StoredValue<u64>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            current: RwSignal::new(None),
            run: StoredValue::new(0),
        }
    }

    pub fn reading(self, id: u64) -> bool {
        self.current.get() == Some(id)
    }

    pub fn stop(self) {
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
        let Ok(synthesis) = window().speech_synthesis() else {
            return;
        };
        let text = spoken(markdown);
        let language = language(&text);
        let voice = voice(&synthesis, language);
        let run = self.run.get_value();
        let parts = parts(&text);
        let last = parts.len();
        for (index, part) in parts.iter().enumerate() {
            let Ok(utterance) = web_sys::SpeechSynthesisUtterance::new_with_text(part) else {
                return;
            };
            utterance.set_lang(language);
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
        if last > 0 {
            self.current.set(Some(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{language, parts, spoken};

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
    fn long_text_is_split_without_losing_words() {
        let text =
            "One short sentence that has some words in it, and then it ends here. ".repeat(20);
        let split = parts(&text);
        assert!(split.len() > 5);
        assert!(split.iter().all(|part| part.chars().count() <= 220));
        assert_eq!(split.join(" "), text.trim());
    }
}
