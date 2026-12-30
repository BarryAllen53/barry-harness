use leptos::{prelude::*, task::spawn_local};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag};
use std::sync::Arc;

use crate::{
    components::picture::{diagram_view, formula_view, picture_view},
    logic::pictures::Picture,
};

const LONG_CODE_LINES: usize = 40;

#[derive(Debug, PartialEq)]
enum Node {
    Group(Tag<'static>, Vec<Node>),
    Text(String),
    Code(String),
    Break,
    Rule,
    Task(bool),
    Plain(String),
    Formula(String, bool),
    Picture(String, String),
}

fn parse(source: &str) -> Vec<Arc<Node>> {
    if is_json(source) {
        return vec![Arc::new(Node::Group(
            Tag::CodeBlock(CodeBlockKind::Fenced("json".into())),
            vec![Node::Text(source.to_owned())],
        ))];
    }
    let source = dollar_formulas(source);
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut stack = Vec::new();
    let mut blocks = Vec::new();
    for event in Parser::new_ext(&source, options) {
        let node = match event {
            Event::Start(tag) => {
                if stack.len() >= 64 {
                    return vec![Arc::new(Node::Plain(source.into_owned()))];
                }
                stack.push((tag.into_static(), Vec::new()));
                continue;
            }
            Event::End(_) => {
                let Some((tag, nodes)) = stack.pop() else {
                    continue;
                };
                local_picture(&tag, &nodes).unwrap_or(Node::Group(tag, nodes))
            }
            Event::Code(value) => Node::Code(value.into_string()),
            Event::InlineHtml(value) if matches!(value.as_ref(), "<br>" | "<br/>" | "<br />") => {
                Node::Break
            }
            Event::Text(value)
            | Event::Html(value)
            | Event::InlineHtml(value)
            | Event::FootnoteReference(value) => Node::Text(value.into_string()),
            Event::InlineMath(value) if is_money(&value) => Node::Text(format!("${value}$")),
            Event::InlineMath(value) => Node::Formula(value.into_string(), false),
            Event::DisplayMath(value) => Node::Formula(value.into_string(), true),
            Event::SoftBreak | Event::HardBreak => Node::Break,
            Event::Rule => Node::Rule,
            Event::TaskListMarker(checked) => Node::Task(checked),
        };
        if let Some((_, nodes)) = stack.last_mut() {
            nodes.push(node);
        } else {
            blocks.push(Arc::new(node));
        }
    }
    blocks
}

fn is_money(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_digit())
        && !value.contains(['\\', '^', '_', '=', '{', '+', '<', '>'])
}

fn local_picture(tag: &Tag<'_>, nodes: &[Node]) -> Option<Node> {
    let Tag::Image { dest_url, .. } = tag else {
        return None;
    };
    let path = percent_decode(dest_url.strip_prefix("file:///").unwrap_or(dest_url));
    let drive = path.as_bytes().get(1) == Some(&b':');
    if !crate::logic::pictures::is_picture_path(&path)
        || path.starts_with(['/', '\\'])
        || (path.contains(':') && !drive)
    {
        return None;
    }
    let mut name = String::new();
    for node in nodes {
        cell_text(node, &mut name);
    }
    if name.is_empty() {
        name.clone_from(&path);
    }
    Some(Node::Picture(path, name))
}

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let code = (first == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        if let Some(code) = code {
            bytes.push(code);
            rest = &after[2..];
        } else {
            bytes.push(first);
            rest = after;
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned())
}

fn dollar_formulas(source: &str) -> std::borrow::Cow<'_, str> {
    if !source.contains("\\(") && !source.contains("\\[") {
        return source.into();
    }
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    let mut fence = None::<String>;
    let mut line_start = true;
    while let Some(first) = rest.chars().next() {
        if line_start {
            let line = rest.split_inclusive('\n').next().unwrap_or(rest);
            let mark = line.trim_start();
            let kind = mark.chars().next().filter(|c| matches!(c, '`' | '~'));
            let ticks: String = kind.map_or_else(String::new, |kind| {
                mark.chars().take_while(|c| *c == kind).collect()
            });
            let was_open = fence.is_some();
            if fence
                .as_ref()
                .is_some_and(|open| ticks.starts_with(open.as_str()) && mark.trim_end() == ticks)
            {
                fence = None;
            } else if !was_open && ticks.len() >= 3 {
                fence = Some(ticks);
            }
            if was_open || fence.is_some() {
                out.push_str(line);
                rest = &rest[line.len()..];
                continue;
            }
        }
        line_start = first == '\n';
        if first == '`' {
            let ticks = rest.len() - rest.trim_start_matches('`').len();
            let end = rest[ticks..]
                .find(&rest[..ticks])
                .map_or(ticks, |at| at + ticks * 2);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let pair = [("\\(", "\\)", "$"), ("\\[", "\\]", "$$")]
            .into_iter()
            .find_map(|(open, close, mark)| {
                let inner = rest.strip_prefix(open)?;
                let end = inner.find(close)?;
                Some((&inner[..end], &inner[end + close.len()..], mark))
            });
        if let Some((inner, after, mark)) = pair {
            out.push_str(mark);
            let inner = inner.trim();
            out.push_str(
                &inner
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            out.push_str(mark);
            rest = after;
            continue;
        }
        if first == '\\' {
            let end = first.len_utf8() + rest[1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&rest[..end]);
            line_start = rest[..end].ends_with('\n');
            rest = &rest[end..];
            continue;
        }
        out.push(first);
        rest = &rest[first.len_utf8()..];
    }
    out.into()
}

fn is_json(source: &str) -> bool {
    let trimmed = source.trim();
    matches!(
        (trimmed.as_bytes().first(), trimmed.as_bytes().last()),
        (Some(b'{'), Some(b'}')) | (Some(b'['), Some(b']'))
    ) && serde_json::from_str::<serde::de::IgnoredAny>(source).is_ok()
}

fn display_json(source: &str) -> String {
    if source.trim().contains('\n') || !is_json(source) {
        return source.to_owned();
    }
    let mut output = String::with_capacity(source.len());
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    for c in source.chars() {
        if quoted {
            output.push(c);
            if c == '"' && !escaped {
                quoted = false;
            }
            escaped = c == '\\' && !escaped;
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                output.push(c);
            }
            '{' | '[' | ',' => {
                output.push(c);
                if c != ',' {
                    depth += 1;
                }
                if depth > 64 || output.len() > source.len().saturating_mul(8) {
                    return source.to_owned();
                }
                output.push('\n');
                output.extend(std::iter::repeat_n(' ', depth * 2));
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                let end = output.trim_end().len();
                if output[..end].ends_with(['{', '[']) {
                    output.truncate(end);
                } else {
                    output.push('\n');
                    output.extend(std::iter::repeat_n(' ', depth * 2));
                }
                output.push(c);
            }
            ':' => output.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            _ => output.push(c),
        }
    }
    output
}

fn code_block(kind: &CodeBlockKind<'_>, nodes: &[Node]) -> AnyView {
    let language = match kind {
        CodeBlockKind::Fenced(info) => info.split_whitespace().next(),
        CodeBlockKind::Indented => None,
    }
    .unwrap_or("Code")
    .to_owned();
    let content: String = nodes
        .iter()
        .filter_map(|node| match node {
            Node::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let language = if language == "Code" && is_json(&content) {
        "json".to_owned()
    } else {
        language
    };
    if language.eq_ignore_ascii_case("mermaid") {
        let source = content.clone();
        return diagram_view(&content, move || {
            code_view(source.clone(), "mermaid".to_owned())
        });
    }
    code_view(content, language)
}

fn code_view(content: String, language: String) -> AnyView {
    let lines = content.lines().count();
    let long = lines > LONG_CODE_LINES;
    let folded = RwSignal::new(long);
    let prefs = crate::logic::prefs::view();
    let wrapped = Memo::new(move |_| prefs.with(|prefs| prefs.wrap_code));
    let code = if language.eq_ignore_ascii_case("json") {
        display_json(&content)
    } else {
        content.clone()
    };
    view! {
        <div class="markdown-code" class:folded=move || folded.get() class:wrapped=move || wrapped.get()>
            <div class="markdown-toolbar">
                <span class="markdown-language">{language.clone()}</span>
                {long.then(|| view! {
                    <button type="button" aria-expanded=move || (!folded.get()).to_string()
                        on:click=move |_| folded.update(|folded| *folded = !*folded)>
                        {move || if folded.get() { format!("Show all {lines} lines") } else { "Show less".to_owned() }}
                    </button>
                })}
                <button type="button" aria-pressed=move || wrapped.get().to_string()
                    on:click=move |_| prefs.update(|prefs| prefs.wrap_code = !prefs.wrap_code)>"Wrap lines"</button>
                <button type="button" on:click=move |_| crate::components::conversation::copy_text(content.clone())>"Copy code"</button>
            </div>
            <pre tabindex="0"><code><syntax-code data-language=language>{code}</syntax-code></code></pre>
        </div>
    }.into_any()
}

fn cell_text(node: &Node, out: &mut String) {
    match node {
        Node::Group(_, nodes) => nodes.iter().for_each(|node| cell_text(node, out)),
        Node::Text(text)
        | Node::Code(text)
        | Node::Plain(text)
        | Node::Formula(text, _)
        | Node::Picture(_, text) => out.push_str(text),
        Node::Break => out.push(' '),
        Node::Task(checked) => out.push_str(if *checked { "[x] " } else { "[ ] " }),
        Node::Rule => {}
    }
}

fn table_csv(rows: &[Node]) -> String {
    let mut out = String::new();
    for row in rows {
        let Node::Group(_, cells) = row else {
            continue;
        };
        let line: Vec<String> = cells
            .iter()
            .map(|cell| {
                let mut text = String::new();
                cell_text(cell, &mut text);
                if text.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", text.replace('"', "\"\""))
                } else {
                    text
                }
            })
            .collect();
        out.push_str(&line.join(","));
        out.push_str("\r\n");
    }
    out
}

fn table_row(row: &Node, alignments: &[Alignment]) -> AnyView {
    let Node::Group(tag, cells) = row else {
        return ().into_any();
    };
    let header = matches!(tag, Tag::TableHead);
    let cells = cells
        .iter()
        .enumerate()
        .map(|(index, cell)| {
            let align = match alignments.get(index) {
                Some(Alignment::Center) => "center",
                Some(Alignment::Right) => "right",
                Some(Alignment::Left) => "left",
                _ => "start",
            };
            let body = render(cell);
            if header {
                view! { <th scope="col" style:text-align=align>{body}</th> }.into_any()
            } else {
                view! { <td style:text-align=align>{body}</td> }.into_any()
            }
        })
        .collect_view();
    view! { <tr>{cells}</tr> }.into_any()
}

fn external_target(url: &str) -> Option<&str> {
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let lower = url.to_ascii_lowercase();
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        .then_some(url)
}

fn link(url: &str, body: AnyView) -> AnyView {
    let Some(target) = external_target(url) else {
        return body;
    };
    let url = target.to_owned();
    let failed = RwSignal::new(false);
    let open = {
        let target = url.clone();
        move || {
            let target = target.clone();
            spawn_local(async move {
                let error = crate::ipc::open_external(&target).await.is_err();
                failed.try_set(error);
            });
        }
    };
    let activate = open.clone();
    view! {
        <a role="link" tabindex="0" data-href=url.clone() title=url
            on:click=move |_| open()
            on:keydown=move |event| { if event.key() == "Enter" && !event.repeat() { activate(); } }>
            {body}
        </a>
        {move || failed.get().then_some(" (Could not open link)")}
    }.into_any()
}

fn render(node: &Node) -> AnyView {
    let (tag, nodes) = match node {
        Node::Group(tag, nodes) => (tag, nodes),
        Node::Plain(text) => {
            return view! { <div class="markdown-plain">{text.clone()}</div> }.into_any();
        }
        Node::Text(text) => return text.clone().into_any(),
        Node::Code(code) => return view! { <code>{code.clone()}</code> }.into_any(),
        Node::Break => return view! { <br/> }.into_any(),
        Node::Formula(source, block) => return formula_view(source, *block),
        Node::Picture(path, name) => {
            return picture_view(&Picture::File(path.clone()), name);
        }
        Node::Rule => return view! { <hr/> }.into_any(),
        Node::Task(checked) => {
            return view! { <input type="checkbox" disabled checked=*checked/> }.into_any();
        }
    };
    if let Tag::CodeBlock(kind) = tag {
        return code_block(kind, nodes);
    }
    if let Tag::Table(alignments) = tag {
        let header = nodes.first().map(|row| table_row(row, alignments));
        let rows = nodes
            .iter()
            .skip(1)
            .map(|row| table_row(row, alignments))
            .collect_view();
        let csv = table_csv(nodes);
        return view! {
            <div class="markdown-table">
                <div class="markdown-toolbar">
                    <span class="markdown-language">"Table"</span>
                    <button type="button" on:click=move |_| crate::components::conversation::copy_text(csv.clone())>"Copy as CSV"</button>
                </div>
                <div class="markdown-table-body" tabindex="0">
                    <table><thead>{header}</thead><tbody>{rows}</tbody></table>
                </div>
            </div>
        }
        .into_any();
    }
    let body = nodes.iter().map(render).collect_view();
    match tag {
        Tag::Paragraph => view! { <p>{body}</p> }.into_any(),
        Tag::Heading { level, .. } => match level {
            HeadingLevel::H1 => view! { <h1>{body}</h1> }.into_any(),
            HeadingLevel::H2 => view! { <h2>{body}</h2> }.into_any(),
            HeadingLevel::H3 => view! { <h3>{body}</h3> }.into_any(),
            HeadingLevel::H4 => view! { <h4>{body}</h4> }.into_any(),
            HeadingLevel::H5 => view! { <h5>{body}</h5> }.into_any(),
            HeadingLevel::H6 => view! { <h6>{body}</h6> }.into_any(),
        },
        Tag::BlockQuote(_) => view! { <blockquote>{body}</blockquote> }.into_any(),
        Tag::List(Some(start)) => view! { <ol start=start.to_string()>{body}</ol> }.into_any(),
        Tag::List(None) => view! { <ul>{body}</ul> }.into_any(),
        Tag::Item => view! { <li>{body}</li> }.into_any(),
        Tag::Strong => view! { <strong>{body}</strong> }.into_any(),
        Tag::Emphasis => view! { <em>{body}</em> }.into_any(),
        Tag::Strikethrough => view! { <del>{body}</del> }.into_any(),
        Tag::Link { dest_url, .. } => link(dest_url, body.into_any()),
        Tag::HtmlBlock => view! { <div class="markdown-plain">{body}</div> }.into_any(),
        _ => body.into_any(),
    }
}

pub fn view(text: Memo<String>) -> impl IntoView {
    let blocks = Memo::new(move |_| text.with(|source| parse(source)));
    view! {
        <div class="markdown">
            <For each=move || blocks.with(|items| 0..items.len()) key=|index| *index let:index>
                {
                    let block = Memo::new(move |_| blocks.with(|items| items.get(index).cloned()));
                    move || block.with(|node| node.as_deref().map(render))
                }
            </For>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline_of(node: &Node, out: &mut String) {
        match node {
            Node::Group(tag, children) => {
                let name = match tag {
                    Tag::Paragraph => String::from("p"),
                    Tag::Heading { level, .. } => match level {
                        HeadingLevel::H1 => String::from("h1"),
                        HeadingLevel::H2 => String::from("h2"),
                        HeadingLevel::H3 => String::from("h3"),
                        HeadingLevel::H4 => String::from("h4"),
                        HeadingLevel::H5 => String::from("h5"),
                        HeadingLevel::H6 => String::from("h6"),
                    },
                    Tag::BlockQuote(_) => String::from("blockquote"),
                    Tag::CodeBlock(kind) => {
                        let language = match kind {
                            CodeBlockKind::Fenced(info) => {
                                info.split_whitespace().next().unwrap_or("Code")
                            }
                            CodeBlockKind::Indented => "Code",
                        };
                        format!("code[{language}]")
                    }
                    Tag::List(Some(start)) => format!("ol start={start}"),
                    Tag::List(None) => String::from("ul"),
                    Tag::Item => String::from("li"),
                    Tag::Table(alignments) => {
                        let names: Vec<&str> = alignments
                            .iter()
                            .map(|alignment| match alignment {
                                Alignment::Left => "left",
                                Alignment::Center => "center",
                                Alignment::Right => "right",
                                Alignment::None => "none",
                            })
                            .collect();
                        format!("table[{}]", names.join(","))
                    }
                    Tag::TableHead => String::from("thead"),
                    Tag::TableRow => String::from("tr"),
                    Tag::TableCell => String::from("cell"),
                    Tag::Strong => String::from("strong"),
                    Tag::Emphasis => String::from("em"),
                    Tag::Strikethrough => String::from("del"),
                    Tag::Link { dest_url, .. } => {
                        format!("link[{}]", external_target(dest_url).unwrap_or("inert"))
                    }
                    Tag::Image { .. } => String::from("alt"),
                    Tag::HtmlBlock => String::from("htmlblock"),
                    other => format!("{other:?}"),
                };
                out.push('(');
                out.push_str(&name);
                for child in children {
                    out.push(' ');
                    outline_of(child, out);
                }
                out.push(')');
            }
            Node::Text(text) => {
                out.push('"');
                out.push_str(text);
                out.push('"');
            }
            Node::Code(code) => {
                out.push_str("(inline ");
                out.push_str(code);
                out.push(')');
            }
            Node::Formula(source, block) => {
                out.push_str(if *block {
                    "(formula block "
                } else {
                    "(formula "
                });
                out.push_str(source);
                out.push(')');
            }
            Node::Picture(path, name) => {
                out.push_str("(picture ");
                out.push_str(path);
                out.push(' ');
                out.push_str(name);
                out.push(')');
            }
            Node::Break => out.push_str("(br)"),
            Node::Rule => out.push_str("(rule)"),
            Node::Task(true) => out.push_str("(task true)"),
            Node::Task(false) => out.push_str("(task false)"),
            Node::Plain(text) => {
                out.push_str("(plain ");
                out.push_str(text);
                out.push(')');
            }
        }
    }

    fn outline(source: &str) -> String {
        let mut out = String::new();
        for node in parse(source) {
            outline_of(&node, &mut out);
            out.push('\n');
        }
        out
    }

    #[test]
    fn render_structured_messages() {
        let result = outline(
            "# Title\n\n## Section\n\n3. **One** and *two*\n   - [x] Done\n   - [ ] ~~Later~~\n\n> Quote\n\n---\n\n`inline`",
        );
        for token in [
            "(h1 ",
            "(h2 ",
            "(ol start=3 ",
            "(ul ",
            "(task true)",
            "(task false)",
            "(strong ",
            "(em ",
            "(del ",
            "(blockquote ",
            "(rule)",
            "(inline inline)",
        ] {
            assert!(result.contains(token), "{token} missing in {result}");
        }
    }

    #[test]
    fn a_table_copies_as_csv_with_quoted_cells() {
        let blocks =
            parse("| Key | Value |\n|---|---|\n| `a` | one, **two** |\n| b | say \"hi\" |");
        let Node::Group(Tag::Table(_), rows) = blocks[0].as_ref() else {
            panic!("a table was expected");
        };
        assert_eq!(
            table_csv(rows),
            "Key,Value\r\na,\"one, two\"\r\nb,\"say \"\"hi\"\"\"\r\n"
        );
    }

    #[test]
    fn formulas_are_found_and_prices_stay_text() {
        let result = outline(r"Area \(a^2\) and $b_1$.");
        assert!(
            result.contains("(formula a^2)") && result.contains("(formula b_1)"),
            "{result}"
        );
        let result = outline("\\[\nx = 1\n\n+ 2\n\\]");
        assert!(result.contains("(formula block x = 1 + 2)"), "{result}");
        for price in ["It costs $5 and $6.", "From $5-$6 a day"] {
            assert!(!outline(price).contains("(formula"), "{price}");
        }
        for code in [r"`\(x\)`", "```\n\\(x\\)\n```", r"open \(x"] {
            assert!(!outline(code).contains("(formula"), "{code}");
        }
        assert!(outline(r"`a` then \(x\)").contains("(formula x)"));
        assert!(outline(r"ünlü \\ \(ş\)").contains("(formula ş)"));
    }

    #[test]
    fn only_local_pictures_are_loaded() {
        assert!(
            outline("![Chart](out/my%20chart.png)").contains("(picture out/my chart.png Chart)")
        );
        assert!(outline("![a](file:///C:/x/a.jpg)").contains("(picture C:/x/a.jpg a)"));
        for other in [
            "![a](https://example.org/a.png)",
            "![a](//host/share/a.png)",
            "![a](data:image/png;base64,AA.png)",
            "![a](notes.txt)",
        ] {
            assert!(outline(other).contains("(alt "), "{other}");
        }
    }

    #[test]
    fn render_aligned_tables() {
        let result = outline("| Key | Value |\n|:---|---:|\n| X | 25 |");
        for token in ["(table[left,right]", "(thead ", "(tr ", "(cell ", "\"25\""] {
            assert!(result.contains(token), "{token} missing in {result}");
        }
    }

    #[test]
    fn keep_untrusted_markup_inert() {
        let result = outline(
            "<script>alert(1)</script>\n\n![image](https://example.org/x) [unsafe](javascript:alert) [safe](https://example.org)",
        );
        assert!(result.contains("(htmlblock \"<script>alert(1)</script>"));
        assert!(result.contains("(alt \"image\")"));
        assert!(result.contains("(link[inert] \"unsafe\")"));
        assert!(result.contains("(link[https://example.org] \"safe\")"));
        for url in [
            "javascript:alert(1)",
            "data:text/plain,x",
            "file:///C:/data",
            "https://host/\n",
        ] {
            assert!(external_target(url).is_none(), "{url}");
        }
        assert!(external_target("https://example.org").is_some());
        assert!(external_target("mailto:a@example.org").is_some());
    }

    #[test]
    fn preserve_streaming_code_and_text() {
        let source = "### Output\n\n```txt\n  **text**\n  next";
        for end in 0..=source.len() {
            let _ = outline(&source[..end]);
        }
        let result = outline(source);
        assert!(
            result.contains("(h3 ")
                && result.contains("(code[txt] \"  **text**\n  next")
                && !result.contains("(strong"),
            "{result}"
        );
    }

    #[test]
    fn format_json_without_changing_keys_numbers_or_escapes() {
        let raw = r#"{"z":123456789012345678901,"a":["a\"b,{}",{},[]],"a":1.2e-9}"#;
        let formatted = display_json(raw);
        assert!(formatted.contains("\n  \"z\": 123456789012345678901,"));
        assert!(formatted.contains(r#""a\"b,{}""#));
        assert_eq!(formatted.matches("\"a\"").count(), 2);
        assert!(formatted.contains("1.2e-9") && is_json(&formatted));
        assert!(outline(raw).contains("(code[json] "));
        assert_eq!(display_json("[1,2]"), "[\n  1,\n  2\n]");
        assert_eq!(display_json("{invalid}"), "{invalid}");
        assert!(!outline("[text](https://example.org)").contains("(code["));
    }

    #[test]
    fn limit_nesting_without_losing_text() {
        let input = format!("{}deep", "> ".repeat(100));
        assert!(matches!(parse(&input)[0].as_ref(), Node::Plain(text) if text == &input));
    }
}
