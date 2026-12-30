use std::path::Path;

use bh_types::ErrorCode;

use crate::guard::ToolError;

pub fn check(path: &Path, content: &str) -> Result<(), ToolError> {
    if has_conflict(content) {
        return Ok(());
    }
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

fn has_conflict(content: &str) -> bool {
    let mut lines = content.lines();
    lines.any(|line| line.starts_with("<<<<<<< "))
        && lines.any(|line| line == "=======")
        && lines.any(|line| line.starts_with(">>>>>>> "))
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

fn check_json(content: &str) -> Result<(), ToolError> {
    let content = content.trim_start_matches('\u{feff}');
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
            while index + 1 < chars.len() && !(chars[index] == '*' && chars[index + 1] == '/') {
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

type OpenStack = Vec<(char, usize)>;
type Branches = (OpenStack, Vec<OpenStack>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    LineComment,
    BlockComment,
    String,
    SingleString,
    Template,
    Raw,
    Regex,
}

#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct Rules {
    single_string: bool,
    template: bool,
    backtick_raw: bool,
    regex: bool,
    cpp_raw: bool,
    nested_comments: bool,
    preprocessor: bool,
}

impl Rules {
    fn for_extension(extension: Option<&str>) -> Self {
        let script = matches!(
            extension,
            Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "css" | "scss" | "php")
        );
        let template = matches!(extension, Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx"));
        let regex = matches!(extension, Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx"));
        let cpp_raw = matches!(extension, Some("c" | "h" | "cc" | "cpp" | "hpp"));
        Self {
            single_string: script,
            template,
            backtick_raw: extension == Some("go"),
            regex,
            cpp_raw,
            nested_comments: matches!(extension, Some("rs" | "kt" | "swift")),
            preprocessor: matches!(
                extension,
                Some("c" | "h" | "cc" | "cpp" | "hpp" | "m" | "mm")
            ),
        }
    }
}

#[allow(clippy::too_many_lines)]
fn check_delimiters(content: &str, rules: Rules) -> Result<(), ToolError> {
    let chars: Vec<char> = content.chars().collect();
    let mut stack: Vec<(char, usize)> = Vec::new();
    let mut line = 1_usize;
    let mut mode = Mode::Normal;
    let mut block_depth = 0_usize;
    let mut regex_class = false;
    let mut interpolations = Vec::new();
    let mut branches: Vec<Branches> = Vec::new();
    let mut uncertain = false;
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
                } else if let Some(prefix) = raw_prefix_len(&chars, index) {
                    match raw_string_end(&chars, index, prefix) {
                        Some(next) => index = next,
                        None => return Err(unterminated_string(line)),
                    }
                } else if (current == 'b' || current == 'c') && chars.get(index + 1) == Some(&'"') {
                    mode = Mode::String;
                    index += 1;
                } else if rules.cpp_raw
                    && current == 'R'
                    && chars.get(index + 1) == Some(&'"')
                    && matches!(
                        word_before(&chars, index).as_str(),
                        "" | "u8" | "u" | "U" | "L"
                    )
                {
                    match cpp_raw_string_end(&chars, index) {
                        Some(next) => index = next,
                        None => return Err(unterminated_string(line)),
                    }
                } else if rules.regex && current == '/' && regex_allowed(&chars, index) {
                    mode = Mode::Regex;
                    regex_class = false;
                } else if rules.preprocessor
                    && current == '#'
                    && let Some(directive) = directive_at(&chars, index)
                {
                    match directive.as_str() {
                        "if" | "ifdef" | "ifndef" => branches.push((stack.clone(), Vec::new())),
                        "else" | "elif" | "elifdef" | "elifndef" => {
                            if let Some((start, ends)) = branches.last_mut() {
                                ends.push(std::mem::replace(&mut stack, start.clone()));
                            }
                        }
                        "endif" => {
                            if let Some((_, mut ends)) = branches.pop() {
                                ends.push(stack.clone());
                                if ends.iter().any(|end| *end != ends[0]) {
                                    uncertain = true;
                                }
                                stack = ends.swap_remove(0);
                            }
                        }
                        _ => {}
                    }
                } else if matches!(current, '(' | '[' | '{') {
                    stack.push((current, line));
                } else if matches!(current, ')' | ']' | '}') {
                    if current == '}' && interpolations.last() == Some(&stack.len()) {
                        interpolations.pop();
                        mode = Mode::Template;
                    }
                    if let Some((open, at)) = stack.pop() {
                        if !uncertain && !pairs(open, current) {
                            return Err(unbalanced(current, line, Some((open, at))));
                        }
                    } else if !uncertain {
                        return Err(unbalanced(current, line, None));
                    }
                }
            }
            Mode::LineComment => {}
            Mode::BlockComment => {
                if rules.nested_comments && current == '/' && chars.get(index + 1) == Some(&'*') {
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
                    if chars.get(index + 1) == Some(&'\n') {
                        line += 1;
                    }
                    index += 1;
                } else if mode == Mode::Template
                    && current == '$'
                    && chars.get(index + 1) == Some(&'{')
                {
                    stack.push(('{', line));
                    interpolations.push(stack.len());
                    mode = Mode::Normal;
                    index += 1;
                } else if (mode == Mode::String && current == '"')
                    || (mode == Mode::SingleString && matches!(current, '\'' | '\n'))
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
            Mode::Regex => {
                if current == '\\' {
                    index += 1;
                } else if current == '[' {
                    regex_class = true;
                } else if current == ']' {
                    regex_class = false;
                } else if current == '/' && !regex_class {
                    mode = Mode::Normal;
                } else if current == '\n' {
                    return Err(unterminated_string(line));
                }
            }
        }
        index += 1;
    }
    if uncertain {
        stack.clear();
    }
    check_closed(mode, &mut stack, line)
}

fn directive_at(chars: &[char], index: usize) -> Option<String> {
    let line_start = chars[..index]
        .iter()
        .rposition(|character| *character == '\n')
        .map_or(0, |position| position + 1);
    if !chars[line_start..index]
        .iter()
        .all(|character| matches!(character, ' ' | '\t'))
    {
        return None;
    }
    Some(
        chars[index + 1..]
            .iter()
            .skip_while(|character| matches!(character, ' ' | '\t'))
            .take_while(|character| character.is_ascii_alphabetic())
            .collect(),
    )
}

fn check_closed(mode: Mode, stack: &mut Vec<(char, usize)>, line: usize) -> Result<(), ToolError> {
    if matches!(
        mode,
        Mode::String
            | Mode::SingleString
            | Mode::Template
            | Mode::Raw
            | Mode::Regex
            | Mode::BlockComment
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

fn word_before(chars: &[char], start: usize) -> String {
    let mut cursor = start;
    while cursor > 0 && (chars[cursor - 1].is_alphanumeric() || chars[cursor - 1] == '_') {
        cursor -= 1;
    }
    chars[cursor..start].iter().collect()
}

fn raw_prefix_len(chars: &[char], start: usize) -> Option<usize> {
    if !matches!(chars.get(start), Some('r' | 'b' | 'c'))
        || (start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_'))
    {
        return None;
    }
    match (chars.get(start), chars.get(start + 1)) {
        (Some('r'), _) => Some(1),
        (Some('b' | 'c'), Some('r')) => Some(2),
        _ => None,
    }
    .filter(|prefix| {
        let mut cursor = start + prefix;
        while chars.get(cursor) == Some(&'#') {
            cursor += 1;
        }
        chars.get(cursor) == Some(&'"')
    })
}

fn raw_string_end(chars: &[char], start: usize, prefix: usize) -> Option<usize> {
    let mut hashes = 0_usize;
    let mut cursor = start + prefix;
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

fn cpp_raw_string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut cursor = start + 2;
    let delimiter_start = cursor;
    while cursor < chars.len() && chars[cursor] != '(' {
        if chars[cursor].is_whitespace() || chars[cursor] == '\\' || chars[cursor] == ')' {
            return None;
        }
        cursor += 1;
    }
    if chars.get(cursor) != Some(&'(') {
        return None;
    }
    let delimiter = &chars[delimiter_start..cursor];
    cursor += 1;
    while cursor < chars.len() {
        if chars[cursor] == ')' {
            let mut probe = cursor + 1;
            let mut matched = true;
            for expected in delimiter {
                if chars.get(probe) != Some(expected) {
                    matched = false;
                    break;
                }
                probe += 1;
            }
            if matched && chars.get(probe) == Some(&'"') {
                return Some(probe);
            }
        }
        cursor += 1;
    }
    None
}

fn regex_allowed(chars: &[char], start: usize) -> bool {
    let mut cursor = start;
    while cursor > 0 {
        cursor -= 1;
        let character = chars[cursor];
        if character.is_whitespace() {
            continue;
        }
        if character.is_alphanumeric() || character == '_' || character == '$' {
            let end = cursor + 1;
            while cursor > 0
                && (chars[cursor - 1].is_alphanumeric()
                    || chars[cursor - 1] == '_'
                    || chars[cursor - 1] == '$')
            {
                cursor -= 1;
            }
            let word: String = chars[cursor..end].iter().collect();
            return matches!(
                word.as_str(),
                "return"
                    | "case"
                    | "typeof"
                    | "instanceof"
                    | "in"
                    | "of"
                    | "new"
                    | "delete"
                    | "void"
                    | "throw"
                    | "else"
                    | "do"
                    | "yield"
                    | "await"
            );
        }
        return matches!(
            character,
            '=' | '('
                | '['
                | '{'
                | ','
                | ':'
                | ';'
                | '!'
                | '&'
                | '|'
                | '?'
                | '+'
                | '-'
                | '*'
                | '%'
                | '<'
                | '>'
                | '~'
                | '^'
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::check;

    fn run(name: &str, content: &str) -> Result<(), String> {
        check(Path::new(name), content).map_err(|error| error.message)
    }

    #[test]
    fn a_file_with_open_conflicts_may_be_settled_step_by_step() {
        let half = "{\n<<<<<<< HEAD\n\"a\": 1\n=======\n\"a\": 2\n>>>>>>> other\n}\n";
        assert!(check(Path::new("a.json"), half).is_ok());
        assert!(check(Path::new("a.json"), "{\n<<<<<<< HEAD\n\"a\": 1\n}").is_err());
    }

    #[test]
    fn templates_follow_expression_boundaries_across_script_formats() {
        for ext in ["js", "mjs", "cjs", "jsx", "ts", "tsx"] {
            let name = format!("view.{ext}");
            for valid in [
                "const value = `${ok ? `<p>${item.name}</p>` : `empty`}`;",
                r#"const value = `${/}/.test(x) ? `${({a: "}"}).a}` : "`"}`;"#,
                r#"const value = `\${literal} \` ${list.map(x => `${x / 2}`).join(",")}`;"#,
                "const value = `${foo(\n{key: `}${{a: 1}.a}`}\n)}`;",
            ] {
                assert!(run(&name, valid).is_ok(), "{name} {valid}");
            }
            for invalid in [
                "const x = `${(value]}`;",
                "const x = `${foo()`",
                "const x = `${`x`}",
            ] {
                assert!(run(&name, invalid).is_err(), "{name} {invalid}");
            }
        }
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
    fn block_comments_nest_only_where_the_language_nests_them() {
        assert!(run("a.js", "/** glob 'src/**' and build/*.sln */\nconst x = 1;").is_ok());
        assert!(run("a.c", "/* see dir/*.c */\nint x;").is_ok());
        assert!(run("a.go", "/* a /* b */\nvar x = 1").is_ok());
        assert!(run("a.rs", "/* a /* b */ c */\nfn f() {}").is_ok());
        assert!(run("a.rs", "/* a /* b */\nfn f() {}").is_err());
    }

    #[test]
    fn a_slash_inside_a_regex_class_does_not_end_the_regex() {
        assert!(
            run(
                "a.js",
                "const a = /\\.(\\d+)(\\.[^/\\\\]*)?$/;\nconst b = 1;"
            )
            .is_ok()
        );
        assert!(run("a.js", "const c = hasSlashes ? /\\\\|[/]/ : /[/]/;").is_ok());
        assert!(run("a.js", "const d = /[(]/.test(x) ? { y: 1 } : null;").is_ok());
        assert!(run("a.js", "const e = {").is_err());
    }

    #[test]
    fn preprocessor_branches_are_read_one_at_a_time() {
        let split = "int f(int a,\n#ifdef X\n int b) {\n#else\n int c) {\n#endif\n  return a;\n}\n";
        assert!(run("a.c", split).is_ok());
        let guarded = "#if defined(__cplusplus)\nextern \"C\" {\n#endif\nint x;\n#if defined(__cplusplus)\n}\n#endif\n";
        assert!(run("a.h", guarded).is_ok());
        let diverging =
            "extern \"C\" {\n#if defined(__cplusplus)\n}\n#elif defined(OTHER)\nint y;\n#endif\n";
        assert!(run("a.h", diverging).is_ok());
        assert!(run("a.c", "int main() {\n#if A\n  return 1;\n#endif\n").is_err());
    }

    #[test]
    fn a_macro_glued_to_a_string_is_not_a_raw_string() {
        assert!(
            run(
                "a.c",
                "static const char *p = DBUS_DATADIR\"/dbus-1\";\nint x;"
            )
            .is_ok()
        );
        assert!(run("a.cpp", "auto s = R\"x(a ( b)x\";\nint y;").is_ok());
        assert!(run("a.rs", "fn f() { let s = r\"a(b\"; }").is_ok());
        assert!(run("a.c", "const char *q = dir\"(x\";\nint z;").is_ok());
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
    fn byte_strings_with_escaped_quotes_are_not_raw_strings() {
        assert!(run("a.rs", "fn main() { let s = b\"\\\"\"; }").is_ok());
        assert!(run("a.rs", "fn main() { let s = b\"{\\\"}\"; }").is_ok());
        assert!(run("a.rs", "fn main() { let s = br#\"{ raw }\"#; }").is_ok());
    }

    #[test]
    fn javascript_regex_literals_hide_their_brackets() {
        assert!(run("a.js", "const re = /\\{/;").is_ok());
        assert!(run("a.ts", "const re = /\\}/;").is_ok());
        assert!(run("a.tsx", "const re = /[{}]/;").is_ok());
    }

    #[test]
    fn an_apostrophe_in_jsx_or_php_text_is_not_a_string() {
        assert!(run("a.tsx", "const x = <p>Don't</p>;\n").is_ok());
        assert!(run("a.php", "<p>Don't</p>\n<?php echo 1; ?>").is_ok());
    }

    #[test]
    fn cpp_raw_strings_hide_their_brackets() {
        assert!(run("a.cpp", "auto s = R\"({ not code })\";").is_ok());
        assert!(run("a.cpp", "auto s = R\"tag({ not code })tag\";").is_ok());
    }

    #[test]
    fn a_json_file_with_a_byte_order_mark_is_accepted() {
        assert!(run("a.json", "\u{feff}{\"a\":1}").is_ok());
    }

    #[test]
    fn a_foreign_extension_is_not_checked() {
        assert!(run("a.md", "unbalanced {{{").is_ok());
    }
}
