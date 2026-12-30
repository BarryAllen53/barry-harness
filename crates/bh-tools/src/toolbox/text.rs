use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    hash::{BuildHasher, Hasher, RandomState},
};

use base64::Engine as _;
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};

use super::{
    Entry, Outcome, Run, ToolContext, calendar, clip, count, fixed, input, invalid, limit, ranked,
    regex, report, strings, tool,
};
use crate::{flag_arg, optional_string, string_arg};

const SOURCE: &str = "text s Text; path s Text file instead";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "text_tool" "compare", "Show a line diff of two texts.", "text* s Old text; other* s New text", Run::Local(compare)),
    tool!(Read "text_tool" "statistics", "Count characters, words, sentences, lines and reading time.", SOURCE, Run::Local(statistics)),
    tool!(Read "text_tool" "extract", "Pull every address, email, IP, version, date, colour, path, number or pattern out of a text, without repeats.", "text s Text; path s Text file instead; kind* urls|emails|ips|versions|dates|colors|paths|numbers|uuids|pattern What to extract; pattern s Pattern when kind is pattern; limit i Most rows, default 200", Run::Local(extract)),
    tool!(Read "text_tool" "test_pattern", "Run a regular expression against samples and show matches and groups before you put it in code.", "pattern* s Regular expression; samples* l Texts to try; replace s Also show the result of this replacement", Run::Local(test_pattern)),
    tool!(Read "text_tool" "change_case", "Convert names between camel, Pascal, snake, kebab, constant, title, upper, lower and slug form.", "values* l Names or texts; case* camel|pascal|snake|kebab|constant|title|upper|lower|slug Target form", Run::Local(change_case)),
    tool!(Read "text_tool" "encode", "Encode text as base64, base64url, URL, hex, HTML or JSON string.", "text* s Text; format* base64|base64url|url|hex|html|json Target", Run::Local(encode)),
    tool!(Read "text_tool" "decode", "Decode base64, base64url, URL, hex, HTML or JSON string text.", "text* s Text; format* base64|base64url|url|hex|html|json Source", Run::Local(decode)),
    tool!(Read "text_tool" "hash", "Compute SHA-256, SHA-512 and CRC-32 of a text or file.", SOURCE, Run::Local(hash)),
    tool!(Read "text_tool" "similarity", "Rank candidate texts by likeness to a text, to find a typo or the intended name.", "text* s Text; candidates* l Texts to rank; limit i Most rows, default 10", Run::Local(similarity)),
    tool!(Read "text_tool" "frequent_words", "Rank the words or word groups of a text.", "text s Text; path s Text file instead; group i Words in a group, 1 to 4, default 1; limit i Most rows, default 50", Run::Local(frequent)),
    tool!(Read "text_tool" "align", "Line up columns of a text separated by a character.", "text* s Text; separator s Separator, default |", Run::Local(align)),
    tool!(Read "text_tool" "fill", "Fill a template with {{name}} places and report missing or unused values.", "template* s Template; values* o Names and values", Run::Local(fill)),
    tool!(Read "text_tool" "characters", "Name every unusual character of a text with its code point and bytes.", "text* s Text; all b Also list plain ASCII", Run::Local(characters)),
    tool!(Read "text_tool" "lists", "Compare two lists: common items, items on one side and repeats.", "left* l First list; right* l Second list; ignore_case b Ignore letter case", Run::Local(lists)),
    tool!(Read "text_tool" "read_token", "Read the header, claims and expiry of a JWT. The signature is not checked.", "text* s Token", Run::Local(token)),
    tool!(Read "text_tool" "identifiers", "Make random UUIDs or short ids. Not for passwords or keys.", "kind uuid|short Default uuid; count i How many, default 1, at most 100", Run::Local(identifiers)),
    tool!(Read "text_tool" "wrap", "Wrap text to a width, keeping paragraphs and prefixes.", "text* s Text; width i Characters per line, default 80; prefix s Text in front of every line", Run::Local(wrap)),
];

fn compare(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let old = string_arg(args, "text")?;
    let new = string_arg(args, "other")?;
    if old == new {
        return Ok("The texts are identical.".to_owned());
    }
    Ok(crate::preview::unified("text", &old, &new))
}

fn statistics(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let words = text.split_whitespace().count();
    let sentences = fixed(r"[.!?…]+(\s|$)").find_iter(&text).count();
    let paragraphs = fixed(r"\n\s*\n")
        .split(&text)
        .filter(|part| !part.trim().is_empty())
        .count();
    let longest = text
        .lines()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or_default();
    Ok(format!(
        "{} characters, {} without spaces, {} bytes\n{words} words, {sentences} sentences, {paragraphs} paragraphs\n{} lines, longest {longest} characters\nabout {} minutes to read",
        text.chars().count(),
        text.chars().filter(|c| !c.is_whitespace()).count(),
        text.len(),
        text.lines().count(),
        words.div_ceil(220)
    ))
}

fn extract(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?;
    let kind = string_arg(args, "kind")?;
    let pattern = match kind.as_str() {
        "urls" => fixed(r#"https?://[^\s"'<>()\[\]{}\\]+"#),
        "emails" => fixed(r"[\w.+-]+@[\w-]+(\.[\w-]+)+"),
        "ips" => fixed(r"\b(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}\b"),
        "versions" => fixed(r"\bv?\d+\.\d+\.\d+(-[\w.]+)?(\+[\w.]+)?\b"),
        "dates" => fixed(r"\b\d{4}-\d\d-\d\d([T ]\d\d:\d\d(:\d\d)?(Z|[+-]\d\d:?\d\d)?)?"),
        "colors" => {
            fixed(r"#([0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3,4})\b|\b(rgb|hsl)a?\([^)]*\)")
        }
        "paths" => fixed(r"([A-Za-z]:)?([\w.@~-]*[/\\])+[\w.@-]+\.\w{1,8}\b"),
        "numbers" => fixed(r"-?\b\d+([.,]\d+)*([eE][+-]?\d+)?\b"),
        "uuids" => fixed(r"\b[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\b"),
        "pattern" => regex(&string_arg(args, "pattern")?)?,
        other => return Err(invalid(format!("unknown kind {other}"))),
    };
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for found in pattern.find_iter(&text) {
        let item = found.as_str().trim_end_matches(['.', ',', ';', ':']);
        let entry = counts.entry(item).or_insert((0, found.start()));
        entry.0 += 1;
    }
    let mut found: Vec<_> = counts
        .into_iter()
        .filter(|(item, _)| !item.is_empty())
        .collect();
    found.sort_by_key(|item| item.1.1);
    let rows: Vec<String> = found
        .into_iter()
        .map(|(item, (times, _))| {
            if times > 1 {
                format!("{item} ({times} times)")
            } else {
                item.to_owned()
            }
        })
        .collect();
    Ok(report("different items", &rows, limit(args, 200)?))
}

fn test_pattern(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let pattern = regex(&string_arg(args, "pattern")?)?;
    let replacement = optional_string(args, "replace")?;
    let mut text = String::new();
    for sample in strings(args, "samples") {
        let _ = writeln!(text, "{:?}", clip(&sample));
        let mut any = false;
        for found in pattern.captures_iter(&sample).take(50) {
            any = true;
            let whole = found.get(0).map_or(0..0, |part| part.range());
            let _ = write!(
                text,
                "  match {:?} at byte {}",
                &sample[whole.clone()],
                whole.start
            );
            for (index, name) in pattern.capture_names().enumerate().skip(1) {
                let label = name.map_or_else(|| index.to_string(), str::to_owned);
                let value = found.get(index).map_or_else(
                    || "nothing".to_owned(),
                    |part| format!("{:?}", part.as_str()),
                );
                let _ = write!(text, ", {label} = {value}");
            }
            text.push('\n');
        }
        if !any {
            text.push_str("  no match\n");
        } else if let Some(new) = &replacement {
            let _ = writeln!(
                text,
                "  becomes {:?}",
                pattern.replace_all(&sample, new.as_str())
            );
        }
    }
    text.push_str("Tested with Rust regex rules: lookaround and backreferences are not supported.");
    Ok(text)
}

fn parts(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (index, c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                found.push(std::mem::take(&mut current));
            }
            continue;
        }
        let before = index.checked_sub(1).map(|at| chars[at]);
        let after = chars.get(index + 1);
        let starts = c.is_uppercase()
            && (before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit())
                || (before.is_some_and(char::is_uppercase)
                    && after.is_some_and(|a| a.is_lowercase())));
        if starts && !current.is_empty() {
            found.push(std::mem::take(&mut current));
        }
        current.push(*c);
    }
    if !current.is_empty() {
        found.push(current);
    }
    found
        .into_iter()
        .map(|part| part.to_lowercase().replace('\u{307}', ""))
        .collect()
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect()
}

fn slug(text: &str) -> String {
    let mut plain = String::new();
    for c in text.to_lowercase().chars() {
        match c {
            'ı' | 'í' | 'ì' | 'î' | 'ï' => plain.push('i'),
            'ş' | 'ś' | 'š' => plain.push('s'),
            'ğ' => plain.push('g'),
            'ç' | 'ć' | 'č' => plain.push('c'),
            'ö' | 'ó' | 'ò' | 'ô' | 'õ' | 'ø' => plain.push('o'),
            'ü' | 'ú' | 'ù' | 'û' => plain.push('u'),
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => plain.push('a'),
            'é' | 'è' | 'ê' | 'ë' | 'ę' => plain.push('e'),
            'ñ' | 'ń' => plain.push('n'),
            'ż' | 'ź' | 'ž' => plain.push('z'),
            'ł' => plain.push('l'),
            'ß' => plain.push_str("ss"),
            'æ' => plain.push_str("ae"),
            c if c.is_ascii_alphanumeric() => plain.push(c),
            c if c.is_alphanumeric() => plain.push(c),
            '\u{0300}'..='\u{036f}' | '\'' | '’' => {}
            _ => plain.push('-'),
        }
    }
    plain
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn change_case(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let case = string_arg(args, "case")?;
    let rows: Vec<String> = strings(args, "values")
        .iter()
        .map(|value| {
            let words = parts(value);
            match case.as_str() {
                "camel" => words
                    .iter()
                    .enumerate()
                    .map(|(index, word)| {
                        if index == 0 {
                            word.clone()
                        } else {
                            capital(word)
                        }
                    })
                    .collect(),
                "pascal" => words.iter().map(|word| capital(word)).collect(),
                "snake" => words.join("_"),
                "kebab" => words.join("-"),
                "constant" => words.join("_").to_uppercase(),
                "title" => words
                    .iter()
                    .map(|word| capital(word))
                    .collect::<Vec<_>>()
                    .join(" "),
                "upper" => value.to_uppercase(),
                "slug" => slug(value),
                _ => value.to_lowercase(),
            }
        })
        .collect();
    Ok(rows.join("\n"))
}

fn encode(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "text")?;
    Ok(match string_arg(args, "format")?.as_str() {
        "base64" => base64::engine::general_purpose::STANDARD.encode(&text),
        "base64url" => base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&text),
        "url" => urlencoding::encode(&text).into_owned(),
        "hex" => text.bytes().fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        }),
        "html" => text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;"),
        "json" => Value::String(text).to_string(),
        other => return Err(invalid(format!("unknown format {other}"))),
    })
}

fn decoded(text: &str) -> Result<Vec<u8>, crate::guard::ToolError> {
    let plain: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '=')
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(plain)
        .map_err(|error| invalid(format!("not base64: {error}")))
}

fn readable(data: Vec<u8>) -> String {
    let length = data.len();
    String::from_utf8(data).unwrap_or_else(|error| {
        let shown: Vec<String> = error
            .as_bytes()
            .iter()
            .take(64)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{length} bytes that are not text: {}", shown.join(" "))
    })
}

fn decode(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "text")?;
    Ok(match string_arg(args, "format")?.as_str() {
        "base64" | "base64url" => readable(decoded(&text)?),
        "url" => urlencoding::decode(&text.replace('+', " "))
            .map_err(|error| invalid(error.to_string()))?
            .into_owned(),
        "hex" => {
            let digits: String = text
                .trim_start_matches("0x")
                .chars()
                .filter(char::is_ascii_hexdigit)
                .collect();
            if !digits.len().is_multiple_of(2) {
                return Err(invalid("hex needs an even number of digits"));
            }
            let data = (0..digits.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&digits[at..at + 2], 16))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| invalid(error.to_string()))?;
            readable(data)
        }
        "html" => entities(&text),
        "json" => serde_json::from_str(&text).map_err(|error| invalid(error.to_string()))?,
        other => return Err(invalid(format!("unknown format {other}"))),
    })
}

pub(super) fn entities(text: &str) -> String {
    fixed(r"&(#[xX][0-9a-fA-F]{1,6}|#\d{1,7}|\w{2,8});")
        .replace_all(text, |found: &regex::Captures<'_>| {
            let name = &found[1];
            let code =
                if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    name.strip_prefix('#')
                        .and_then(|digits| digits.parse().ok())
                };
            if let Some(c) = code.and_then(char::from_u32) {
                return c.to_string();
            }
            match name {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "quot" => "\"",
                "apos" => "'",
                "nbsp" => " ",
                "copy" => "©",
                "hellip" => "…",
                "ndash" => "–",
                "mdash" => "—",
                "euro" => "€",
                _ => return found[0].to_owned(),
            }
            .to_owned()
        })
        .into_owned()
}

fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |mut sum, byte| {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ (0xedb8_8320 & (sum & 1).wrapping_neg());
        }
        sum
    })
}

fn hash(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let data = match (args["text"].as_str(), args["path"].as_str()) {
        (Some(text), None) => text.as_bytes().to_vec(),
        (None, Some(_)) => super::read_bytes(&super::existing(context, args, "path")?)?,
        _ => return Err(invalid("give either text or path")),
    };
    let long = Sha512::digest(&data)
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        });
    Ok(format!(
        "sha256 {}\nsha512 {long}\ncrc32 {:08x}\n{} bytes",
        crate::hex(Sha256::digest(&data).into()),
        crc(&data),
        data.len()
    ))
}

pub(super) fn distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (index, a) in left.chars().enumerate() {
        let mut corner = row[0];
        row[0] = index + 1;
        for (at, b) in right.iter().enumerate() {
            let cost = corner + usize::from(a != *b);
            corner = row[at + 1];
            row[at + 1] = cost.min(corner + 1).min(row[at] + 1);
        }
    }
    row[right.len()]
}

fn similarity(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text: String = string_arg(args, "text")?.chars().take(500).collect();
    let mut found: Vec<(usize, String)> = strings(args, "candidates")
        .into_iter()
        .take(5000)
        .map(|candidate| {
            let short: String = candidate.chars().take(500).collect();
            let longest = text.chars().count().max(short.chars().count()).max(1);
            let changes = distance(&text.to_lowercase(), &short.to_lowercase()).min(longest);
            ((longest - changes) * 100 / longest, candidate)
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(share, candidate)| format!("{share}% {}", clip(&candidate)))
        .collect();
    Ok(report("candidates, closest first", &rows, limit(args, 10)?))
}

fn frequent(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = input(context, args)?.to_lowercase();
    let size = count(args, "group", 1)?.clamp(1, 4);
    let words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '_')
        .filter(|word| !word.is_empty())
        .collect();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for group in words.windows(size) {
        *counts.entry(group.join(" ")).or_default() += 1;
    }
    let rows: Vec<String> = ranked(counts)
        .into_iter()
        .map(|(word, times)| format!("{times} {word}"))
        .collect();
    Ok(report("different entries", &rows, limit(args, 50)?))
}

fn align(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "text")?;
    let mark = optional_string(args, "separator")?
        .filter(|mark| !mark.is_empty())
        .unwrap_or_else(|| "|".to_owned());
    let rows: Vec<Vec<&str>> = text
        .lines()
        .map(|line| line.split(mark.as_str()).map(str::trim).collect())
        .collect();
    let mut widths: Vec<usize> = Vec::new();
    for row in &rows {
        for (index, cell) in row.iter().enumerate() {
            if index == widths.len() {
                widths.push(0);
            }
            widths[index] = widths[index].max(cell.chars().count());
        }
    }
    let glue = if mark.trim().is_empty() {
        mark
    } else {
        format!(" {mark} ")
    };
    let lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(index, cell)| format!("{cell:<width$}", width = widths[index]))
                .collect();
            cells.join(&glue).trim().to_owned()
        })
        .collect();
    Ok(lines.join("\n"))
}

fn fill(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let template = string_arg(args, "template")?;
    let values = args["values"]
        .as_object()
        .ok_or_else(|| invalid("values must be an object"))?;
    let mut missing = BTreeSet::new();
    let mut used = BTreeSet::new();
    let text = fixed(r"\{\{\s*([\w.-]+)\s*\}\}")
        .replace_all(&template, |found: &regex::Captures<'_>| {
            let name = found[1].to_owned();
            let Some(value) = values.get(&name) else {
                missing.insert(name);
                return found[0].to_owned();
            };
            used.insert(name);
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
        })
        .into_owned();
    let unused: Vec<&str> = values
        .keys()
        .filter(|name| !used.contains(*name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(invalid(format!(
            "no value for {}",
            missing.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(if unused.is_empty() {
        text
    } else {
        format!("{text}\n\n[not used: {}]", unused.join(", "))
    })
}

fn characters(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "text")?;
    let all = flag_arg(args, "all");
    let rows: Vec<String> = text
        .chars()
        .enumerate()
        .filter(|(_, c)| all || !matches!(*c, ' '..='~' | '\n'))
        .map(|(index, c)| {
            let mut buffer = [0; 4];
            let bytes: Vec<String> = c
                .encode_utf8(&mut buffer)
                .bytes()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let kind = match c {
                '\u{00a0}' => "no-break space",
                '\u{200b}' => "zero width space",
                '\u{200c}' | '\u{200d}' => "zero width joiner",
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => "changes text direction",
                '\u{feff}' => "byte order mark",
                '\u{fffd}' => "replacement character, text was damaged",
                '\u{0300}'..='\u{036f}' => "combining accent",
                '\u{fe00}'..='\u{fe0f}' => "variation selector",
                c if c.is_control() => "control character",
                c if c.is_whitespace() => "space",
                c if c.is_alphabetic() => "letter",
                c if c.is_numeric() => "digit",
                _ => "symbol",
            };
            format!(
                "{index}: {c:?} U+{:04X} {kind}, bytes {}",
                u32::from(c),
                bytes.join(" ")
            )
        })
        .collect();
    Ok(report("characters", &rows, 500))
}

#[allow(clippy::unnecessary_wraps)]
fn lists(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let fold = flag_arg(args, "ignore_case");
    let side = |key: &str| -> (BTreeSet<String>, Vec<String>) {
        let mut seen = BTreeSet::new();
        let mut repeats = Vec::new();
        for item in strings(args, key) {
            let item = if fold {
                item.trim().to_lowercase()
            } else {
                item.trim().to_owned()
            };
            if !seen.insert(item.clone()) {
                repeats.push(item);
            }
        }
        (seen, repeats)
    };
    let (left, left_repeats) = side("left");
    let (right, right_repeats) = side("right");
    let list = |label: &str, items: Vec<&String>| {
        format!(
            "{label} ({}): {}",
            items.len(),
            items
                .iter()
                .map(|item| item.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok([
        list("in both", left.intersection(&right).collect()),
        list("only in the first", left.difference(&right).collect()),
        list("only in the second", right.difference(&left).collect()),
        list("repeated in the first", left_repeats.iter().collect()),
        list("repeated in the second", right_repeats.iter().collect()),
    ]
    .join("\n"))
}

fn token(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "text")?;
    let pieces: Vec<&str> = text
        .trim()
        .trim_start_matches("Bearer ")
        .split('.')
        .collect();
    if pieces.len() != 3 {
        return Err(invalid("a JWT has three parts separated by dots"));
    }
    let part = |raw: &str| -> Result<Value, crate::guard::ToolError> {
        serde_json::from_slice(&decoded(raw)?)
            .map_err(|error| invalid(format!("not a JWT: {error}")))
    };
    let header = part(pieces[0])?;
    let claims = part(pieces[1])?;
    let mut shown = format!("header {header}\nclaims {claims}");
    for (key, label) in [("iat", "issued"), ("nbf", "valid from"), ("exp", "expires")] {
        if let Some(seconds) = claims[key].as_i64() {
            let _ = write!(shown, "\n{label} {} UTC", calendar::show(seconds));
        }
    }
    if header["alg"] == "none" {
        shown.push_str("\nThis token is not signed.");
    }
    shown.push_str("\nThe signature was not checked.");
    Ok(shown)
}

fn random() -> [u8; 32] {
    let mut hash = Sha256::new();
    for index in 0..4_u8 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u8(index);
        hash.update(hasher.finish().to_le_bytes());
    }
    if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        hash.update(now.as_nanos().to_le_bytes());
    }
    hash.finalize().into()
}

fn identifiers(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let short = args["kind"] == "short";
    let rows: Vec<String> = (0..count(args, "count", 1)?.clamp(1, 100))
        .map(|_| {
            let mut data = random();
            data[6] = data[6] & 0x0f | 0x40;
            data[8] = data[8] & 0x3f | 0x80;
            let hex = crate::hex(data);
            if short {
                hex[..12].to_owned()
            } else {
                format!(
                    "{}-{}-{}-{}-{}",
                    &hex[..8],
                    &hex[8..12],
                    &hex[12..16],
                    &hex[16..20],
                    &hex[20..32]
                )
            }
        })
        .collect();
    Ok(rows.join("\n"))
}

fn wrap(_: &ToolContext<'_>, args: &Value) -> Outcome {
    let text = string_arg(args, "text")?;
    let prefix = optional_string(args, "prefix")?.unwrap_or_default();
    let width = count(args, "width", 80)?
        .clamp(10, 1000)
        .saturating_sub(prefix.chars().count())
        .max(1);
    let mut lines = Vec::new();
    for paragraph in fixed(r"\r?\n\s*\r?\n").split(&text) {
        if !lines.is_empty() {
            lines.push(prefix.trim_end().to_owned());
        }
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(format!("{prefix}{line}"));
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(format!("{prefix}{line}"));
    }
    Ok(lines.join("\n"))
}
