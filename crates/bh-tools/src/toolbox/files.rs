use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    Entry, Outcome, Run, ToolContext, calendar, check, extension, failed, files, folder, invalid,
    limit, name_of, report, size, tool,
};
use crate::{guard::ToolError, string_arg};

const SCOPE: &str = "path s Folder, default the whole project; glob s Limit to file names; limit i Most rows, default 50";

pub(super) const TOOLS: &[Entry] = &[
    tool!(Read "file_scan" "duplicates", "Find files with identical content and the space they waste.", SCOPE, Run::Local(duplicates)),
    tool!(Read "file_scan" "largest", "Rank files by size.", SCOPE, Run::Local(largest)),
    tool!(Read "file_scan" "recent", "List files by last change, newest first.", SCOPE, Run::Local(recent)),
    tool!(Read "file_scan" "empty", "Find empty files and folders without files.", SCOPE, Run::Local(empty)),
    tool!(Read "file_scan" "encodings", "Find files with a byte order mark, mixed line endings, a missing final newline or text that is not UTF-8.", SCOPE, Run::Local(encodings)),
    tool!(Read "file_scan" "wrong_types", "Find files whose content does not match their extension.", SCOPE, Run::Local(types)),
    tool!(Read "file_scan" "folder_sizes", "Rank folders by total size and file count.", SCOPE, Run::Local(folders)),
    tool!(Read "file_scan" "compare_folders", "Compare two folders: files on one side only and files that differ.", "path* s First folder; other* s Second folder; limit i Most rows, default 100", Run::Local(compare)),
    tool!(Read "file_scan" "manifest", "List SHA-256 checksums of files, in the format sha256sum checks.", SCOPE, Run::Local(manifest)),
    tool!(Read "file_scan" "bad_names", "Find names that break on other systems: reserved words, letter case clashes, long paths and trailing dots.", SCOPE, Run::Local(names)),
    tool!(Read "file_scan" "links", "List symbolic links and flag broken ones.", SCOPE, Run::Local(links)),
    tool!(Read "file_scan" "extensions", "Count files and bytes for each extension.", SCOPE, Run::Local(extensions)),
];

fn sized(context: &ToolContext<'_>, args: &Value) -> Result<Vec<(u64, PathBuf)>, ToolError> {
    Ok(files(context, args)?
        .into_iter()
        .filter_map(|path| Some((path.metadata().ok()?.len(), path)))
        .collect())
}

fn digest(path: &Path) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut file = std::fs::File::open(path).ok()?;
    let mut block = vec![0; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut block).ok()?;
        if read == 0 {
            return Some(hash.finalize().into());
        }
        hash.update(&block[..read]);
    }
}

fn duplicates(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut sizes: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    for (bytes, path) in sized(context, args)? {
        if bytes > 0 {
            sizes.entry(bytes).or_default().push(path);
        }
    }
    let mut groups = Vec::new();
    for (bytes, paths) in sizes.into_iter().filter(|(_, paths)| paths.len() > 1) {
        let mut same: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
        for path in paths {
            check(context)?;
            if let Some(hash) = digest(&path) {
                same.entry(hash).or_default().push(path);
            }
        }
        for paths in same.into_values().filter(|paths| paths.len() > 1) {
            let wasted = bytes * (paths.len() as u64 - 1);
            let names: Vec<String> = paths.iter().map(|path| name_of(context, path)).collect();
            groups.push((wasted, names));
        }
    }
    groups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total: u64 = groups.iter().map(|group| group.0).sum();
    let rows: Vec<String> = groups
        .into_iter()
        .map(|(wasted, names)| format!("{} wasted: {}", size(wasted), names.join(" = ")))
        .collect();
    Ok(format!(
        "{} wasted in total\n{}",
        size(total),
        report("groups of identical files", &rows, limit(args, 50)?)
    ))
}

fn largest(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut found = sized(context, args)?;
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let rows: Vec<String> = found
        .iter()
        .map(|(bytes, path)| format!("{}  {}", size(*bytes), name_of(context, path)))
        .collect();
    Ok(report("files, largest first", &rows, limit(args, 50)?))
}

fn recent(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut found: Vec<(SystemTime, PathBuf)> = files(context, args)?
        .into_iter()
        .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let rows: Vec<String> = found
        .iter()
        .map(|(time, path)| {
            let seconds = time
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            format!(
                "{} UTC  {}",
                calendar::show(i64::try_from(seconds).unwrap_or_default()),
                name_of(context, path)
            )
        })
        .collect();
    Ok(report("files, newest first", &rows, limit(args, 50)?))
}

fn empty(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows: Vec<String> = sized(context, args)?
        .into_iter()
        .filter(|(bytes, _)| *bytes == 0)
        .map(|(_, path)| name_of(context, &path))
        .collect();
    let base = folder(context, args, "path")?;
    let root = super::root(context)?;
    let mut full: BTreeSet<PathBuf> = BTreeSet::new();
    let mut every = Vec::new();
    for entry in crate::walk::walk(&root, &base, crate::walk::Options::default())
        .0
        .flatten()
    {
        check(context)?;
        if crate::walk::is_dir(&entry) {
            every.push(entry.into_path());
        } else {
            let mut current = entry.path().parent();
            while let Some(parent) = current {
                if !full.insert(parent.to_path_buf()) {
                    break;
                }
                current = parent.parent();
            }
        }
    }
    rows.extend(
        every
            .iter()
            .filter(|path| !full.contains(*path))
            .map(|path| format!("{}/", name_of(context, path))),
    );
    Ok(report("empty files and folders", &rows, limit(args, 50)?))
}

fn encodings(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    for (bytes, path) in sized(context, args)? {
        check(context)?;
        if bytes == 0 || bytes > super::MAX_SCANNED_BYTES {
            continue;
        }
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let mut problems = Vec::new();
        if data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]) {
            problems.push("UTF-16");
        } else if data.iter().take(8000).any(|byte| *byte == 0) {
            continue;
        } else {
            if data.starts_with(&[0xef, 0xbb, 0xbf]) {
                problems.push("byte order mark");
            }
            if std::str::from_utf8(&data).is_err() {
                problems.push("not UTF-8");
            }
            let lines = data.split(|byte| *byte == b'\n').count() - 1;
            let windows = data.windows(2).filter(|pair| pair == b"\r\n").count();
            if windows > 0 && windows < lines {
                problems.push("mixed line endings");
            }
            if data.last() != Some(&b'\n') {
                problems.push("no final newline");
            }
        }
        if !problems.is_empty() {
            rows.push(format!(
                "{}: {}",
                name_of(context, &path),
                problems.join(", ")
            ));
        }
    }
    Ok(report("files to look at", &rows, limit(args, 50)?))
}

pub(super) fn kind(head: &[u8]) -> Option<&'static str> {
    const SIGNATURES: [(&[u8], &str); 22] = [
        (b"\x89PNG\r\n\x1a\n", "png"),
        (b"\xff\xd8\xff", "jpg"),
        (b"GIF8", "gif"),
        (b"%PDF-", "pdf"),
        (b"PK\x03\x04", "zip"),
        (b"\x1f\x8b", "gz"),
        (b"7z\xbc\xaf\x27\x1c", "7z"),
        (b"Rar!\x1a\x07", "rar"),
        (b"\x7fELF", "elf"),
        (b"MZ", "exe"),
        (b"SQLite format 3\0", "sqlite"),
        (b"\0asm", "wasm"),
        (b"OggS", "ogg"),
        (b"fLaC", "flac"),
        (b"ID3", "mp3"),
        (b"wOFF", "woff"),
        (b"wOF2", "woff2"),
        (b"BM", "bmp"),
        (b"\x28\xb5\x2f\xfd", "zst"),
        (b"\xca\xfe\xba\xbe", "class"),
        (b"dex\n", "dex"),
        (b"\0\0\x01\0", "ico"),
    ];
    if head.starts_with(b"RIFF") && head.len() >= 12 {
        return match &head[8..12] {
            b"WEBP" => Some("webp"),
            b"WAVE" => Some("wav"),
            b"AVI " => Some("avi"),
            _ => None,
        };
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return Some("mp4");
    }
    SIGNATURES
        .iter()
        .find(|(signature, _)| head.starts_with(signature))
        .map(|(_, name)| *name)
}

fn types(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    for path in files(context, args)? {
        check(context)?;
        let mut head = [0; 16];
        let Ok(read) = std::fs::File::open(&path)
            .and_then(|mut file| std::io::Read::read(&mut file, &mut head))
        else {
            continue;
        };
        let named = extension(&path);
        let found = kind(&head[..read]);
        let known: &[&str] = match found {
            Some("jpg") => &["jpg", "jpeg", "jfif"],
            Some("zip") => &[
                "zip", "jar", "apk", "aab", "docx", "xlsx", "pptx", "odt", "epub", "whl", "vsix",
                "nupkg", "war", "ipa", "xpi", "aar",
            ],
            Some("gz") => &["gz", "tgz", "svgz"],
            Some("exe") => &["exe", "dll", "sys", "node", "pyd", "ocx", "scr"],
            Some("elf") => &["so", "o", "elf", "bin", "node", "ko", ""],
            Some("sqlite") => &["sqlite", "sqlite3", "db", "db3", "gpkg"],
            Some("mp4") => &["mp4", "m4a", "m4v", "mov", "heic", "avif", "3gp"],
            Some("ogg") => &["ogg", "oga", "opus", "ogv"],
            Some("ico") => &["ico", "cur"],
            Some("class") => &["class", "dylib", "a"],
            Some(one) => {
                if one != named {
                    rows.push(format!("{} holds {one} data", name_of(context, &path)));
                }
                continue;
            }
            None => {
                if matches!(
                    named.as_str(),
                    "png"
                        | "jpg"
                        | "jpeg"
                        | "gif"
                        | "webp"
                        | "pdf"
                        | "zip"
                        | "exe"
                        | "wasm"
                        | "woff2"
                ) && read > 0
                {
                    rows.push(format!(
                        "{} does not hold {named} data",
                        name_of(context, &path)
                    ));
                }
                continue;
            }
        };
        if !known.contains(&named.as_str()) {
            rows.push(format!(
                "{} holds {} data",
                name_of(context, &path),
                found.unwrap_or_default()
            ));
        }
    }
    Ok(report(
        "files with a misleading extension",
        &rows,
        limit(args, 50)?,
    ))
}

fn folders(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let base = folder(context, args, "path")?;
    let mut totals: BTreeMap<PathBuf, (u64, usize)> = BTreeMap::new();
    for (bytes, path) in sized(context, args)? {
        let mut current = path.parent();
        while let Some(parent) = current {
            let entry = totals.entry(parent.to_path_buf()).or_default();
            entry.0 += bytes;
            entry.1 += 1;
            if parent == base {
                break;
            }
            current = parent.parent();
        }
    }
    let mut found: Vec<_> = totals.into_iter().collect();
    found.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(path, (bytes, total))| {
            format!(
                "{}  {total} files  {}/",
                size(bytes),
                name_of(context, &path)
            )
        })
        .collect();
    Ok(report("folders, largest first", &rows, limit(args, 50)?))
}

fn compare(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let side = |key: &str| -> Result<BTreeMap<String, (u64, PathBuf)>, ToolError> {
        string_arg(args, key)?;
        let base = folder(context, args, key)?;
        let scope = serde_json::json!({"path": args[key]});
        Ok(sized(context, &scope)?
            .into_iter()
            .map(|(bytes, path)| {
                let name = path
                    .strip_prefix(&base)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                (name, (bytes, path))
            })
            .collect())
    };
    let left = side("path")?;
    let right = side("other")?;
    let mut rows = Vec::new();
    let mut same = 0;
    for (name, (bytes, path)) in &left {
        check(context)?;
        match right.get(name) {
            None => rows.push(format!("only in the first: {name}")),
            Some((other, place)) if bytes != other || digest(path) != digest(place) => {
                rows.push(format!(
                    "different: {name} ({} / {})",
                    size(*bytes),
                    size(*other)
                ));
            }
            Some(_) => same += 1,
        }
    }
    rows.extend(
        right
            .keys()
            .filter(|name| !left.contains_key(*name))
            .map(|name| format!("only in the second: {name}")),
    );
    Ok(format!(
        "{same} identical files\n{}",
        report("differences", &rows, limit(args, 100)?)
    ))
}

fn manifest(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    let most = limit(args, 50)?;
    let found = files(context, args)?;
    for path in found.iter().take(most) {
        check(context)?;
        let hash = digest(path)
            .ok_or_else(|| failed(format!("{} cannot be read", name_of(context, path))))?;
        rows.push(format!("{}  {}", crate::hex(hash), name_of(context, path)));
    }
    if found.len() > most {
        rows.push(format!(
            "… and {} more files; raise limit",
            found.len() - most
        ));
    }
    Ok(rows.join("\n"))
}

fn names(context: &ToolContext<'_>, args: &Value) -> Outcome {
    const RESERVED: [&str; 12] = [
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3", "lpt4",
    ];
    let mut rows = Vec::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    for path in files(context, args)? {
        let name = name_of(context, &path);
        for part in name.split('/') {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if RESERVED.contains(&stem.as_str()) {
                rows.push(format!("{name}: Windows reserves {stem}"));
            }
            if part.ends_with(['.', ' ']) || part.contains(['<', '>', ':', '"', '|', '?', '*']) {
                rows.push(format!("{name}: Windows cannot store this name"));
            }
        }
        if name.chars().count() > 200 {
            rows.push(format!(
                "{name}: {} characters is close to the Windows limit",
                name.chars().count()
            ));
        }
        if let Some(other) = seen.insert(name.to_lowercase(), name.clone()) {
            rows.push(format!("{name} and {other} differ only by letter case"));
        }
    }
    Ok(report("risky names", &rows, limit(args, 50)?))
}

fn links(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let base = folder(context, args, "path")?;
    let mut rows = Vec::new();
    for entry in crate::walk::walk(
        &super::root(context)?,
        &base,
        crate::walk::Options::default(),
    )
    .0
    .flatten()
    {
        check(context)?;
        if entry.path_is_symlink() {
            let target =
                std::fs::read_link(entry.path()).map_err(|error| failed(error.to_string()))?;
            let state = if entry.path().exists() {
                ""
            } else {
                " (broken)"
            };
            rows.push(format!(
                "{} -> {}{state}",
                name_of(context, entry.path()),
                target.display()
            ));
        }
    }
    Ok(report("symbolic links", &rows, limit(args, 50)?))
}

fn extensions(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut totals: BTreeMap<String, (u64, usize)> = BTreeMap::new();
    for (bytes, path) in sized(context, args)? {
        let entry = totals.entry(extension(&path)).or_default();
        entry.0 += bytes;
        entry.1 += 1;
    }
    if totals.is_empty() {
        return Err(invalid("no files here"));
    }
    let mut found: Vec<_> = totals.into_iter().collect();
    found.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| a.0.cmp(&b.0)));
    let rows: Vec<String> = found
        .into_iter()
        .map(|(kind, (bytes, total))| {
            let kind = if kind.is_empty() {
                "(none)"
            } else {
                kind.as_str()
            };
            format!("{kind}: {total} files, {}", size(bytes))
        })
        .collect();
    Ok(report("extensions", &rows, limit(args, 50)?))
}
