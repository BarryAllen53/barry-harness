use std::path::Path;

use bh_types::ErrorCode;

use crate::guard::ToolError;

pub fn check(path: &Path, content: &str) -> Result<(), ToolError> {
    let extension = extension(path);
    match extension.as_deref() {
        Some("json") => check_json(content),
        Some(
            "rs" | "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "css" | "scss" | "go" | "java"
            | "c" | "h" | "cc" | "cpp" | "hpp" | "cs" | "kt" | "swift" | "php" | "m" | "mm",
        ) => check_delimiters(content, Rules::for_extension(extension.as_deref())),
        _ => Ok(()),
    }
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

fn check_json(content: &str) -> Result<(), ToolError> {
    if serde_json::from_str::<serde_json::Value>(content).is_ok() {
        return Ok(());
    }
    let stripped = strip_jsonc(content);
    serde_json::from_str::<serde_json::Value>(&stripped)
        .map(|_| ())
        .map_err(|error| {
            ToolError::new(
                ErrorCode::ToolInvalidInput,
                format!(
                    "the result is not valid JSON (line {}, column {}): {error}",
                    error.line(),
                    error.column()
                ),
            )
        })
}

fn strip_jsonc(content: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    let mut without_comments = String::with_capacity(content.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let current = chars[index];
        if in_string {
            without_comments.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            without_comments.push(current);
            index += 1;
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < chars.len()
                && !(chars[index] == '*' && chars[index + 1] == '/')
            {
                index += 1;
            }
            index = (index + 2).min(chars.len());
            continue;
        }
        without_comments.push(current);
        index += 1;
    }

    let chars: Vec<char> = without_comments.chars().collect();
    let mut cleaned = String::with_capacity(without_comments.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let current = chars[index];
        if in_string {
            cleaned.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            cleaned.push(current);
            index += 1;
            continue;
        }
        if current == ',' {
            let mut next = index + 1;
            while next < chars.len() && chars[next].is_whitespace() {
                next += 1;
            }
            if next < chars.len() && matches!(chars[next], '}' | ']') {
                index += 1;
                continue;
            }
        }
        cleaned.push(current);
        index += 1;
    }
    cleaned
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    LineComment,
    BlockComment,
    String,
    SingleString,
    Template,
    Raw,
}

#[derive(Clone, Copy)]
struct Rules {
    single_string: bool,
    template: bool,
    backtick_raw: bool,
}

impl Rules {
    fn for_extension(extension: Option<&str>) -> Self {
        let script = matches!(
            extension,
            Some(
                "js" | "jsx"
                    | "mjs"
                    | "cjs"
                    | "ts"
                    | "tsx"
                    | "css"
                    | "scss"
                    | "php"
            )
        );
        let template = matches!(
            extension,
            Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx")
        );
        Self {
            single_string: script,
            template,
            backtick_raw: extension == Some("go"),
        }
    }
}

fn check_delimiters(content: &str, rules: Rules) -> Result<(), ToolError> {
    let chars: Vec<char> = content.chars().collect();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut line = 1_usize;
    let mut mode = Mode::Normal;
    let mut block_depth = 0_usize;
    let mut index = 0_usize;
    while index < chars.len() {
        let current = chars[index];
        if current == '\n' {
            line += 1;
            if mode == Mode::LineComment {
                mode = Mode::Normal;
            }
        }
        match mode {
            Mode::Normal => {
                if current == '/' && chars.get(index + 1) == Some(&'/') {
                    mode = Mode::LineComment;
                    index += 1;
                } else if current == '/' && chars.get(index + 1) == Some(&'*') {
                    mode = Mode::BlockComment;
                    block_depth = 1;
                    index += 1;
                } else if current == '"' {
                    mode = Mode::String;
                } else if current == '\'' {
                    if rules.single_string {
                        mode = Mode::SingleString;
                    } else if let Some(next) = char_literal_end(&chars, index) {
                        index = next;
                    }
                } else if current == '`' {
                    if rules.template {
                        mode = Mode::Template;
                    } else if rules.backtick_raw {
                        mode = Mode::Raw;
                    }
                } else if matches!(current, 'r' | 'b') {
                    if is_raw_string_start(&chars, index) {
                        match raw_string_end(&chars, index) {
                            Some(next) => index = next,
                            None => return Err(unterminated_string(line)),
                        }
                    }
                } else if matches!(current, '(' | '[' | '{') {
                    stack.push((current, line));
                } else if matches!(current, ')' | ']' | '}') {
                    if let Some((open, at)) = stack.pop() {
                        if !pairs(open, current) {
                            return Err(unbalanced(current, line, Some((open, at))));
                        }
                    } else {
                        return Err(unbalanced(current, line, None));
                    }
                }
            }
            Mode::LineComment => {}
            Mode::BlockComment => {
                if current == '/' && chars.get(index + 1) == Some(&'*') {
                    block_depth += 1;
                    index += 1;
                } else if current == '*' && chars.get(index + 1) == Some(&'/') {
                    block_depth -= 1;
                    index += 1;
                    if block_depth == 0 {
                        mode = Mode::Normal;
                    }
                }
            }
            Mode::String | Mode::SingleString | Mode::Template => {
                if current == '\\' {
                    index += 1;
                } else if (mode == Mode::String && current == '"')
                    || (mode == Mode::SingleString && current == '\'')
                    || (mode == Mode::Template && current == '`')
                {
                    mode = Mode::Normal;
                }
            }
            Mode::Raw => {
                if current == '`' {
                    mode = Mode::Normal;
                }
            }
        }
        index += 1;
    }
    if matches!(
        mode,
        Mode::String | Mode::SingleString | Mode::Template | Mode::Raw | Mode::BlockComment
    ) {
        return Err(unterminated_string(line));
    }
    if let Some((open, at)) = stack.pop() {
        return Err(ToolError::new(
            ErrorCode::ToolInvalidInput,
            format!(
                "the result leaves {open} opened at line {at} without its closing bracket, so it was not saved"
            ),
        ));
    }
    Ok(())
}

fn unterminated_string(line: usize) -> ToolError {
    ToolError::new(
        ErrorCode::ToolInvalidInput,
        format!("the result leaves a string or comment open at line {line}, so it was not saved"),
    )
}

fn pairs(open: char, close: char) -> bool {
    matches!((open, close), ('(', ')') | ('[', ']') | ('{', '}'))
}

fn unbalanced(close: char, line: usize, open: Option<(char, usize)>) -> ToolError {
    let detail = open.map_or_else(
        || format!("line {line} closes with {close}, but nothing is open"),
        |(open, at)| format!("line {line} closes {close}, but line {at} opened {open}"),
    );
    ToolError::new(
        ErrorCode::ToolInvalidInput,
        format!("{detail}, so the result was not saved"),
    )
}

fn char_literal_end(chars: &[char], start: usize) -> Option<usize> {
    let next = *chars.get(start + 1)?;
    if next == '\\' {
        let closing = start + 3;
        return (chars.get(closing) == Some(&'\'')).then_some(closing);
    }
    (chars.get(start + 2) == Some(&'\'')).then_some(start + 2)
}

fn is_raw_string_start(chars: &[char], start: usize) -> bool {
    let mut cursor = start + 1;
    while chars.get(cursor) == Some(&'#') {
        cursor += 1;
    }
    chars.get(cursor) == Some(&'"')
}

fn raw_string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut hashes = 0_usize;
    let mut cursor = start + 1;
    while chars.get(cursor) == Some(&'#') {
        hashes += 1;
        cursor += 1;
    }
    if chars.get(cursor) != Some(&'"') {
        return None;
    }
    cursor += 1;
    while cursor < chars.len() {
        if chars[cursor] == '"' {
            let mut closing = 0_usize;
            let mut probe = cursor + 1;
            while closing < hashes && chars.get(probe) == Some(&'#') {
                closing += 1;
                probe += 1;
            }
            if closing == hashes {
                return Some(probe.saturating_sub(1));
            }
        }
        cursor += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::check;

    fn run(name: &str, content: &str) -> Result<(), String> {
        check(Path::new(name), content).map_err(|error| error.message)
    }

    #[test]
    fn balanced_code_passes() {
        assert!(run("a.rs", "fn main() { let x = (1, [2, 3]); }").is_ok());
    }

    #[test]
    fn an_unclosed_brace_is_refused() {
        let error = run("a.rs", "fn main() { if true { }").unwrap_err();
        assert!(error.contains("leaves { opened"));
    }

    #[test]
    fn brackets_inside_strings_and_comments_are_ignored() {
        assert!(run("a.rs", "fn main() { let s = \"{(]\"; // }\n }").is_ok());
        assert!(run("a.js", "/* { */ const x = 1;").is_ok());
        assert!(run("a.js", "const x = '{(]';").is_ok());
        assert!(run("a.js", "const x = `{(]`;").is_ok());
        assert!(run("a.go", "var x = `{(]`").is_ok());
    }

    #[test]
    fn a_rust_lifetime_is_not_a_char_literal() {
        assert!(run("a.rs", "fn f<'a>(x: &'a str) -> &'a str { x }").is_ok());
    }

    #[test]
    fn a_raw_string_hides_its_brackets() {
        assert!(run("a.rs", "fn main() { let s = r#\"{ not code }\"#; }").is_ok());
    }

    #[test]
    fn an_unterminated_string_is_refused() {
        assert!(run("a.rs", "fn main() { let s = \"oops").is_err());
        assert!(run("a.rs", "fn main() { let s = r#\"oops").is_err());
        assert!(run("a.js", "const x = 'oops").is_err());
    }

    #[test]
    fn invalid_json_is_refused() {
        let error = run("a.json", "{\"a\": }").unwrap_err();
        assert!(error.contains("not valid JSON"));
    }

    #[test]
    fn json_with_comments_and_trailing_commas_passes() {
        assert!(
            run(
                "tsconfig.json",
                "{\n  // a comment\n  \"a\": 1,\n  /* block */\n  \"b\": [1, 2,],\n}"
            )
            .is_ok()
        );
    }

    #[test]
    fn a_foreign_extension_is_not_checked() {
        assert!(run("a.md", "unbalanced {{{").is_ok());
    }
}
