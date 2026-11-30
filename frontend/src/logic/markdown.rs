use leptos::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Bullets(Vec<Vec<Inline>>),
    Code(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Strong(String),
    Code(String),
    Link { text: String, href: Option<String> },
}

pub fn parse(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut fence: Option<String> = None;
    let mut paragraph = String::new();
    let mut bullets: Vec<Vec<Inline>> = Vec::new();
    let flush =
        |blocks: &mut Vec<Block>, paragraph: &mut String, bullets: &mut Vec<Vec<Inline>>| {
            if !bullets.is_empty() {
                blocks.push(Block::Bullets(std::mem::take(bullets)));
            }
            if !paragraph.trim().is_empty() {
                blocks.push(Block::Paragraph(inline(paragraph.trim())));
            }
            paragraph.clear();
        };
    for line in text.lines() {
        if let Some(buffer) = fence.as_mut() {
            if line.trim_start().starts_with("```") {
                blocks.push(Block::Code(buffer.trim_end().to_owned()));
                fence = None;
            } else {
                buffer.push_str(line);
                buffer.push('\n');
            }
            continue;
        }
        if line.trim_start().starts_with("```") {
            flush(&mut blocks, &mut paragraph, &mut bullets);
            fence = Some(String::new());
            continue;
        }
        let item = line.trim_start();
        if let Some(rest) = item.strip_prefix("- ").or_else(|| item.strip_prefix("* ")) {
            if !paragraph.trim().is_empty() {
                blocks.push(Block::Paragraph(inline(paragraph.trim())));
                paragraph.clear();
            }
            bullets.push(inline(rest.trim()));
            continue;
        }
        if line.trim().is_empty() {
            flush(&mut blocks, &mut paragraph, &mut bullets);
            continue;
        }
        if !bullets.is_empty() {
            flush(&mut blocks, &mut paragraph, &mut bullets);
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(line.trim());
    }
    if let Some(buffer) = fence {
        blocks.push(Block::Code(buffer.trim_end().to_owned()));
    }
    flush(&mut blocks, &mut paragraph, &mut bullets);
    blocks
}

pub fn inline(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    let mut plain = String::new();
    let flush_plain = |plain: &mut String, out: &mut Vec<Inline>| {
        if !plain.is_empty() {
            out.push(Inline::Text(std::mem::take(plain)));
        }
    };
    while index < chars.len() {
        let rest = &chars[index..];
        if rest.starts_with(&['*', '*'])
            && let Some(end) = find(&rest[2..], &['*', '*'])
        {
            let inner: String = rest[2..2 + end].iter().collect();
            if !inner.trim().is_empty() {
                flush_plain(&mut plain, &mut out);
                out.push(Inline::Strong(inner));
                index += end + 4;
                continue;
            }
        }
        if rest[0] == '`'
            && let Some(end) = find(&rest[1..], &['`'])
        {
            let inner: String = rest[1..=end].iter().collect();
            flush_plain(&mut plain, &mut out);
            out.push(Inline::Code(inner));
            index += end + 2;
            continue;
        }
        if rest[0] == '['
            && let Some(close) = find(rest, &[']'])
        {
            let after = &rest[close + 1..];
            if after.first() == Some(&'(')
                && let Some(paren) = find(after, &[')'])
            {
                let text: String = rest[1..close].iter().collect();
                let href: String = after[1..paren].iter().collect();
                flush_plain(&mut plain, &mut out);
                out.push(Inline::Link {
                    text,
                    href: safe_href(&href),
                });
                index += close + 1 + paren + 1;
                continue;
            }
        }
        plain.push(rest[0]);
        index += 1;
    }
    flush_plain(&mut plain, &mut out);
    out
}

fn find(chars: &[char], pattern: &[char]) -> Option<usize> {
    if pattern.is_empty() || chars.len() < pattern.len() {
        return None;
    }
    (0..=chars.len() - pattern.len())
        .find(|start| chars[*start..*start + pattern.len()] == *pattern)
}

pub fn safe_href(href: &str) -> Option<String> {
    let trimmed = href.trim();
    let lower = trimmed.to_ascii_lowercase();
    let allowed = lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:");
    allowed.then(|| trimmed.to_owned())
}

fn inline_views(inlines: Vec<Inline>) -> impl IntoView {
    inlines
        .into_iter()
        .map(|part| match part {
            Inline::Text(text) => view! { <>{text}</> }.into_any(),
            Inline::Strong(text) => view! { <strong>{text}</strong> }.into_any(),
            Inline::Code(text) => view! { <code>{text}</code> }.into_any(),
            Inline::Link { text, href } => match href {
                Some(href) => view! {
                    <a href=href rel="noopener noreferrer" target="_blank">
                        {text}
                    </a>
                }
                .into_any(),
                None => view! { <>{text}</> }.into_any(),
            },
        })
        .collect_view()
}

pub fn view(text: &str) -> AnyView {
    parse(text)
        .into_iter()
        .map(|block| match block {
            Block::Paragraph(inlines) => view! { <p>{inline_views(inlines)}</p> }.into_any(),
            Block::Bullets(items) => view! {
                <ul class="markdown-list">
                    {items
                        .into_iter()
                        .map(|item| view! { <li>{inline_views(item)}</li> })
                        .collect_view()}
                </ul>
            }
            .into_any(),
            Block::Code(code) => view! { <pre class="markdown-code">{code}</pre> }.into_any(),
        })
        .collect_view()
        .into_any()
}

#[cfg(test)]
mod tests {
    use super::{Block, Inline, parse, safe_href};

    #[test]
    fn paragraphs_bullets_and_fences_are_split_in_order() {
        let blocks = parse("Intro.\n\n- one\n- two\n\n```\nlet a = 1;\n```\nAfter.");
        assert!(
            matches!(&blocks[0], Block::Paragraph(parts) if parts == &[Inline::Text("Intro.".into())])
        );
        assert!(matches!(&blocks[1], Block::Bullets(items) if items.len() == 2));
        assert!(matches!(&blocks[2], Block::Code(code) if code == "let a = 1;"));
        assert!(matches!(&blocks[3], Block::Paragraph(_)));
    }

    #[test]
    fn emphasis_and_code_are_read_inside_a_paragraph() {
        let blocks = parse("a **bold** and `code` end");
        let Block::Paragraph(parts) = &blocks[0] else {
            panic!("a paragraph");
        };
        assert!(parts.contains(&Inline::Strong("bold".into())));
        assert!(parts.contains(&Inline::Code("code".into())));
    }

    #[test]
    fn only_http_https_and_mailto_links_are_kept() {
        assert_eq!(
            safe_href("https://example.com"),
            Some("https://example.com".to_owned())
        );
        assert_eq!(safe_href("mailto:a@b.c"), Some("mailto:a@b.c".to_owned()));
        assert_eq!(safe_href("javascript:alert(1)"), None);
        assert_eq!(safe_href("data:text/html,x"), None);
        let blocks = parse("[bad](javascript:alert(1)) and [good](https://example.com)");
        let Block::Paragraph(parts) = &blocks[0] else {
            panic!("a paragraph");
        };
        assert!(parts.contains(&Inline::Link {
            text: "bad".to_owned(),
            href: None
        }));
        assert!(parts.contains(&Inline::Link {
            text: "good".to_owned(),
            href: Some("https://example.com".to_owned())
        }));
    }

    #[test]
    fn a_fence_that_never_closes_still_becomes_code() {
        let blocks = parse("```\nlet a = 1;");
        assert!(matches!(&blocks[0], Block::Code(code) if code == "let a = 1;"));
    }
}
