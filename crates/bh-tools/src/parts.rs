use std::{fmt::Write as _, path::Path};

use serde_json::{Value, json};

use crate::{guard::resolve, patch, preview::unified, write::match_line_endings};

const JOIN_WITHIN: usize = 3;
const MAX_CHANGED_LINES: usize = 3000;

enum Piece {
    Same(String),
    Change { old: String, new: String },
}

pub fn of(name: &str, arguments: &str, root: &Path) -> Vec<String> {
    let shown = split(name, arguments, root).unwrap_or_default();
    if shown.len() > 1 { shown } else { Vec::new() }
}

fn split(name: &str, arguments: &str, root: &Path) -> Option<Vec<String>> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    match name {
        "write_file" | "edit_file" => {
            let (old, new) = sides(name, &args, root)?;
            Some(changes(&pieces(&old, new)?))
        }
        "multi_edit" => Some(
            args["edits"]
                .as_array()?
                .iter()
                .map(|edit| {
                    let side = |key: &str| edit[key].as_str().unwrap_or_default();
                    body(&unified("", side("old_string"), side("new_string")))
                })
                .collect(),
        ),
        "apply_patch" => patch::parts(args["patch"].as_str()?),
        _ => None,
    }
}

pub fn keep(
    name: &str,
    arguments: &str,
    root: &Path,
    declined: &[usize],
) -> Result<String, String> {
    let refused =
        || "the declined parts no longer match this change; nothing was written".to_owned();
    let mut args: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let total = split(name, arguments, root).ok_or_else(refused)?.len();
    if declined.iter().any(|part| *part >= total) {
        return Err(refused());
    }
    if (0..total).all(|part| declined.contains(&part)) {
        return Err("the operator declined every part of this change".to_owned());
    }
    match name {
        "write_file" | "edit_file" => {
            let (old, new) = sides(name, &args, root).ok_or_else(refused)?;
            let merged = merge(&pieces(&old, new).ok_or_else(refused)?, declined);
            let key = if name == "write_file" {
                "content"
            } else {
                "new_string"
            };
            args[key] = json!(merged);
        }
        "multi_edit" => {
            let edits = args["edits"].as_array_mut().ok_or_else(refused)?;
            let mut index = 0;
            edits.retain(|_| {
                index += 1;
                !declined.contains(&(index - 1))
            });
        }
        _ => {
            let text = args["patch"].as_str().ok_or_else(refused)?;
            args["patch"] = json!(patch::without(text, declined).ok_or_else(refused)?);
        }
    }
    Ok(args.to_string())
}

fn sides<'a>(name: &str, args: &'a Value, root: &Path) -> Option<(String, &'a str)> {
    if name == "edit_file" {
        let new = args["new_string"].as_str()?;
        return Some((match_line_endings(new, args["old_string"].as_str()?), new));
    }
    let new = args["content"].as_str()?;
    let path = resolve(root, args["path"].as_str()?).ok()?;
    let old = std::fs::read_to_string(path).ok()?;
    Some((match_line_endings(new, &old), new))
}

fn body(diff: &str) -> String {
    diff.lines()
        .filter(|line| !line.starts_with("--- ") && !line.starts_with("+++ "))
        .fold(String::new(), |mut text, line| {
            text.push_str(line);
            text.push('\n');
            text
        })
}

fn pieces(old: &str, new: &str) -> Option<Vec<Piece>> {
    let old: Vec<&str> = old.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_end, new_end) = (old.len() - tail, new.len() - tail);
    if old_end - head > MAX_CHANGED_LINES || new_end - head > MAX_CHANGED_LINES {
        return None;
    }
    let mut found = vec![Piece::Same(old[..head].concat())];
    let mut quiet: Vec<&str> = Vec::new();
    for op in crate::preview::diff(&old[head..old_end], &new[head..new_end]) {
        let (line, added) = match op {
            crate::preview::Op::Same(line) => {
                quiet.push(line);
                continue;
            }
            crate::preview::Op::Delete(line) => (line, false),
            crate::preview::Op::Insert(line) => (line, true),
        };
        if quiet.len() >= JOIN_WITHIN || !matches!(found.last(), Some(Piece::Change { .. })) {
            if !quiet.is_empty() {
                found.push(Piece::Same(quiet.concat()));
            }
            found.push(Piece::Change {
                old: String::new(),
                new: String::new(),
            });
        } else if let Some(Piece::Change { old, new }) = found.last_mut() {
            for line in &quiet {
                old.push_str(line);
                new.push_str(line);
            }
        }
        quiet.clear();
        if let Some(Piece::Change { old, new }) = found.last_mut() {
            if added { new } else { old }.push_str(line);
        }
    }
    found.push(Piece::Same(quiet.concat() + &old[old_end..].concat()));
    Some(found)
}

fn changes(pieces: &[Piece]) -> Vec<String> {
    let mut line = 1;
    let mut shown = Vec::new();
    for piece in pieces {
        match piece {
            Piece::Same(text) => line += text.lines().count(),
            Piece::Change { old, new } => {
                let mut text = format!("@@ line {line} @@\n");
                for old in old.lines() {
                    let _ = writeln!(text, "-{old}");
                }
                for new in new.lines() {
                    let _ = writeln!(text, "+{new}");
                }
                line += old.lines().count();
                shown.push(text);
            }
        }
    }
    shown
}

fn merge(pieces: &[Piece], declined: &[usize]) -> String {
    let mut text = String::new();
    let mut index = 0;
    for piece in pieces {
        match piece {
            Piece::Same(same) => text.push_str(same),
            Piece::Change { old, new } => {
                text.push_str(if declined.contains(&index) { old } else { new });
                index += 1;
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{keep, of};
    use crate::tests::{context, scratch};

    fn kept(name: &str, args: &Value, root: &std::path::Path, declined: &[usize]) -> Value {
        serde_json::from_str(&keep(name, &args.to_string(), root, declined).unwrap()).unwrap()
    }

    #[test]
    fn a_rewritten_file_keeps_the_declined_lines_and_its_line_endings() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n").unwrap();
        let args = json!({"path":"a.txt","content":"one\n2\n3\n4\n5\n6\n7\neight\n"});
        let parts = of("write_file", &args.to_string(), &root);
        assert_eq!(
            parts,
            ["@@ line 1 @@\n-1\n+one\n", "@@ line 8 @@\n+eight\n"]
        );
        let first = kept("write_file", &args, &root, &[1]);
        assert_eq!(first["content"], "one\n2\n3\n4\n5\n6\n7\n");
        let second = kept("write_file", &args, &root, &[0]);
        assert_eq!(second["content"], "1\n2\n3\n4\n5\n6\n7\neight\n");
        assert!(keep("write_file", &args.to_string(), &root, &[0, 1]).is_err());
        assert!(keep("write_file", &args.to_string(), &root, &[2]).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_single_change_is_not_split() {
        let root = scratch();
        let args = json!({"path":"a.txt","old_string":"a\nb","new_string":"a\nc"});
        assert_eq!(
            of("edit_file", &args.to_string(), &root),
            Vec::<String>::new()
        );
        let args = json!({"path":"new.txt","content":"a\nb\n"});
        assert_eq!(
            of("write_file", &args.to_string(), &root),
            Vec::<String>::new()
        );
        assert_eq!(
            of("run_shell", r#"{"command":"ls"}"#, &root),
            Vec::<String>::new()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn declined_edits_are_left_out() {
        let root = scratch();
        let edit = |old: &str, new: &str| json!({"old_string":old,"new_string":new});
        let args = json!({"path":"a","edits":[edit("a","b"),edit("c","d"),edit("e","f")]});
        assert_eq!(of("multi_edit", &args.to_string(), &root).len(), 3);
        let left = kept("multi_edit", &args, &root, &[1]);
        assert_eq!(left["edits"], json!([edit("a", "b"), edit("e", "f")]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_patch_without_a_declined_part_still_applies() {
        let root = scratch();
        std::fs::write(root.join("a.txt"), "1\n2\n3\n4\n\n6\n").unwrap();
        std::fs::write(root.join("gone.txt"), "x\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-1\n+one\n 2\n@@\n 4\n\n-6\n+six\n*** End of File\n*** Add File: b.txt\n+new\n+\n+end\n*** Delete File: gone.txt\n*** End Patch";
        let args = json!({"patch":patch});
        assert_eq!(of("apply_patch", &args.to_string(), &root).len(), 4);
        let left = keep("apply_patch", &args.to_string(), &root, &[0, 3]).unwrap();
        let ctx = context(&root);
        for path in ["a.txt", "gone.txt"] {
            crate::execute("read_file", &json!({"path":path}).to_string(), &ctx).await;
        }
        let outcome = crate::execute("apply_patch", &left, &ctx).await;
        assert!(!outcome.is_error, "{}", outcome.content);
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("a.txt"), "1\n2\n3\n4\n\nsix\n");
        assert_eq!(read("b.txt"), "new\n\nend\n");
        assert_eq!(read("gone.txt"), "x\n");
        std::fs::remove_dir_all(root).unwrap();
    }
}
