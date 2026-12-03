use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct JsonText(String);

#[derive(Debug, thiserror::Error)]
#[error("text is not valid JSON: {0}")]
pub struct InvalidJson(#[source] serde_json::Error);

impl JsonText {
    pub fn new(text: String) -> Result<Self, InvalidJson> {
        serde_json::from_str::<IgnoredAny>(&text).map_err(InvalidJson)?;
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for JsonText {
    type Error = InvalidJson;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(text)
    }
}

impl From<JsonText> for String {
    fn from(text: JsonText) -> Self {
        text.0
    }
}

pub fn repaired_tool_arguments(input: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<Value>(input) {
        return value.is_object().then(|| input.to_owned());
    }
    let escaped = escape_control_and_backslashes(input);
    if let Some(valid) = object_text(&escaped) {
        return Some(valid);
    }
    let quoted = escape_ambiguous_quotes(&escaped);
    if let Some(valid) = object_text(&quoted) {
        return Some(valid);
    }
    object_text(&remove_trailing_commas(&quoted))
}

fn object_text(text: &str) -> Option<String> {
    serde_json::from_str::<Value>(text)
        .ok()
        .filter(Value::is_object)
        .map(|_| text.to_owned())
}

fn escape_control_and_backslashes(input: &str) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(input.len() + 16);
    let mut characters = input.chars().peekable();
    let mut in_string = false;
    while let Some(character) = characters.next() {
        if !in_string {
            if character == '"' {
                in_string = true;
            }
            output.push(character);
            continue;
        }
        match character {
            '\\' => {
                let Some(next) = characters.peek().copied() else {
                    output.push_str("\\\\");
                    break;
                };
                if next == 'u' {
                    output.push('\\');
                    output.push(characters.next().unwrap_or('u'));
                    for _ in 0..4 {
                        match characters.next() {
                            Some(digit) => output.push(digit),
                            None => break,
                        }
                    }
                } else if matches!(next, '"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') {
                    output.push('\\');
                    output.push(characters.next().unwrap_or(next));
                } else {
                    output.push_str("\\\\");
                }
            }
            '"' => {
                in_string = false;
                output.push('"');
            }
            character if character.is_control() => {
                let _ = match character {
                    '\n' => write!(output, "\\n"),
                    '\r' => write!(output, "\\r"),
                    '\t' => write!(output, "\\t"),
                    '\u{8}' => write!(output, "\\b"),
                    '\u{c}' => write!(output, "\\f"),
                    other => write!(output, "\\u{:04x}", u32::from(other)),
                };
            }
            other => output.push(other),
        }
    }
    if in_string {
        output.push('"');
    }
    output
}

#[derive(Clone, Copy)]
enum Context {
    Object { expect_key: bool },
    Array,
}

fn escape_ambiguous_quotes(input: &str) -> String {
    let mut output = String::with_capacity(input.len() + 16);
    let mut characters = input.chars().peekable();
    let mut in_string = false;
    let mut contexts = Vec::new();
    while let Some(character) = characters.next() {
        if in_string {
            match character {
                '\\' => {
                    output.push('\\');
                    if let Some(next) = characters.next() {
                        output.push(next);
                    }
                }
                '"' => {
                    let closing = {
                        let lookahead = characters.clone();
                        let mut next = None;
                        for candidate in lookahead {
                            if !candidate.is_whitespace() {
                                next = Some(candidate);
                                break;
                            }
                        }
                        let expect_key =
                            matches!(contexts.last(), Some(Context::Object { expect_key: true }));
                        match next {
                            None => true,
                            Some(':') if expect_key => true,
                            Some(',' | '}' | ']') if !expect_key => true,
                            _ => false,
                        }
                    };
                    if closing {
                        in_string = false;
                        output.push('"');
                    } else {
                        output.push_str("\\\"");
                    }
                }
                other => output.push(other),
            }
            continue;
        }
        match character {
            '"' => {
                in_string = true;
                output.push('"');
            }
            '{' => {
                contexts.push(Context::Object { expect_key: true });
                output.push('{');
            }
            '[' => {
                contexts.push(Context::Array);
                output.push('[');
            }
            '}' | ']' => {
                contexts.pop();
                output.push(character);
            }
            ',' => {
                if let Some(Context::Object { expect_key }) = contexts.last_mut() {
                    *expect_key = true;
                }
                output.push(',');
            }
            ':' => {
                if let Some(Context::Object { expect_key }) = contexts.last_mut() {
                    *expect_key = false;
                }
                output.push(':');
            }
            other => output.push(other),
        }
    }
    output
}

fn remove_trailing_commas(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut characters = input.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(character) = characters.next() {
        if in_string {
            output.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        if character == '"' {
            in_string = true;
            output.push(character);
            continue;
        }
        if character == ',' {
            let lookahead = characters.clone();
            for next in lookahead {
                if next.is_whitespace() {
                    continue;
                }
                if !matches!(next, '}' | ']') {
                    output.push(',');
                }
                break;
            }
            continue;
        }
        output.push(character);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::repaired_tool_arguments;

    fn repaired(input: &str) -> String {
        repaired_tool_arguments(input).expect("the arguments are repaired")
    }

    #[test]
    fn valid_arguments_are_unchanged() {
        assert_eq!(
            repaired(r#"{"path":"a.txt","content":"line\nnext"}"#),
            r#"{"path":"a.txt","content":"line\nnext"}"#
        );
    }

    #[test]
    fn raw_control_characters_and_windows_paths_are_escaped() {
        let text = repaired("{\"path\":\"C:\\Users\\me\",\"content\":\"one\ntwo\"}");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["path"], r"C:\Users\me");
        assert_eq!(value["content"], "one\ntwo");
    }

    #[test]
    fn triple_quotes_and_inner_quotes_are_preserved() {
        let text = repaired(r#"{"content": "print("""hi""")"}"#);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["content"], "print(\"\"\"hi\"\"\")");
    }

    #[test]
    fn trailing_commas_and_unknown_escapes_are_repaired() {
        let text = repaired(r#"{"pattern":"\d+",}"#);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["pattern"], r"\d+");
    }

    #[test]
    fn non_object_arguments_are_not_accepted() {
        assert!(repaired_tool_arguments("[1,2]").is_none());
        assert!(repaired_tool_arguments("not json").is_none());
    }
}
