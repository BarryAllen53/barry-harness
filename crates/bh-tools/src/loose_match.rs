use std::ops::Range;

const SHOWN_LINES: usize = 12;
const SHOWN_CHARS: usize = 200;

fn plain(line: &str) -> String {
    line.trim_end()
        .chars()
        .map(|character| match character {
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' => '"',
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

pub(crate) struct Loose {
    pub span: Range<usize>,
    pub new: String,
}

pub(crate) fn find(text: &str, old: &str, new: &str) -> Option<Loose> {
    let wanted: Vec<&str> = old.strip_suffix('\n').unwrap_or(old).split('\n').collect();
    let expected: Vec<String> = wanted.iter().map(|line| plain(line)).collect();
    if expected.iter().all(|line| line.trim().is_empty()) {
        return None;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let plain_lines: Vec<String> = lines.iter().map(|line| plain(line)).collect();
    let mut matches = plain_lines
        .windows(expected.len())
        .enumerate()
        .filter(|(_, window)| *window == expected.as_slice());
    let (first, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let found = &lines[first..first + expected.len()];
    let start: usize = lines[..first].iter().map(|line| line.len() + 1).sum();
    let mut end = start + found.iter().map(|line| line.len() + 1).sum::<usize>() - 1;
    if old.ends_with('\n') {
        if end >= text.len() {
            return None;
        }
        end += 1;
    }
    let mut from = 0;
    let new = new
        .split('\n')
        .map(|line| {
            let same = wanted[from..].iter().position(|old| *old == line);
            same.map_or(line, |offset| {
                let kept = found[from + offset];
                from += offset + 1;
                kept
            })
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(Loose {
        span: start..end,
        new,
    })
}

pub(crate) fn explain(text: &str, old: &str, new: &str, name: &str) -> String {
    let missing = format!("old_string was not found in {name}");
    if new.trim().chars().count() >= 8 && text.contains(new) {
        return format!(
            "{missing}, but new_string is already there; the edit looks applied, so check the file before repeating it"
        );
    }
    let wanted: Vec<&str> = old.trim_matches('\n').split('\n').map(str::trim).collect();
    let lines: Vec<&str> = text.split('\n').collect();
    let best = (0..lines.len())
        .map(|start| {
            let equal = wanted
                .iter()
                .zip(&lines[start..])
                .filter(|(wanted, line)| !wanted.is_empty() && **wanted == line.trim())
                .count();
            (equal, start)
        })
        .max_by_key(|(equal, start)| (*equal, std::cmp::Reverse(*start)))
        .filter(|(equal, _)| *equal > 0)
        .or_else(|| similar(&wanted, &lines).map(|start| (0, start)));
    let Some((_, start)) = best else {
        return format!("{missing}; read the file again and copy the text exactly");
    };
    let shown: Vec<String> = lines[start..]
        .iter()
        .take(wanted.len().min(SHOWN_LINES))
        .enumerate()
        .map(|(offset, line)| {
            let line: String = line.chars().take(SHOWN_CHARS).collect();
            format!("{}\t{line}", start + offset + 1)
        })
        .collect();
    format!(
        "{missing}. The closest text is below; copy it exactly, including the indentation:\n{}",
        shown.join("\n")
    )
}

fn similar(wanted: &[&str], lines: &[&str]) -> Option<usize> {
    let anchor = wanted.iter().find(|line| line.chars().count() >= 8)?;
    if lines.len() > 5000 || anchor.chars().count() > SHOWN_CHARS {
        return None;
    }
    let length = anchor.chars().count();
    let offset = wanted.iter().position(|line| line == anchor)?;
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim().chars().count().abs_diff(length) <= length / 3)
        .map(|(index, line)| (crate::suggest::distance(anchor, line.trim()), index))
        .min()
        .filter(|(changes, _)| *changes <= length / 3)
        .map(|(_, index)| index.saturating_sub(offset))
}

#[cfg(test)]
mod tests {
    use super::{explain, find};

    #[test]
    fn trailing_spaces_and_typographic_characters_still_match() {
        let text = "one\nlet a = \u{201c}x\u{201d};  \nlast\n";
        let old = "let a = \"x\";\nlast";
        let found = find(text, old, "let a = \"x\";\nend").unwrap();
        let mut edited = text.to_owned();
        edited.replace_range(found.span, &found.new);
        assert_eq!(edited, "one\nlet a = \u{201c}x\u{201d};  \nend\n");
    }

    #[test]
    fn indentation_differences_and_repeated_text_do_not_match() {
        assert!(find("    call()  \n", "call()", "x").is_none());
        assert!(find("a  \nb\na \n", "a", "c").is_none());
    }

    #[test]
    fn a_missed_edit_shows_the_closest_lines() {
        let text = "fn a() {\n    let total = 1;\n}\n";
        let near = explain(text, "  let total = 1;", "  let total = 2;", "a.rs");
        assert!(near.contains("2\t    let total = 1;"), "{near}");
        let typo = explain(text, "let totals = 1;", "let total = 2;", "a.rs");
        assert!(typo.contains("2\t    let total = 1;"), "{typo}");
        let done = explain(text, "let gone = 0;", "let total = 1;", "a.rs");
        assert!(done.contains("already there"), "{done}");
    }
}
