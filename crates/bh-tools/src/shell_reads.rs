use std::path::Path;

use crate::{Shell, guard::resolve};

const READERS: [&str; 5] = ["cat", "type", "get-content", "gc", "head"];
const SEARCHERS: [&str; 4] = ["select-string", "sls", "findstr", "grep"];
const LISTERS: [&str; 4] = ["get-childitem", "gci", "ls", "dir"];
const SLICERS: [&str; 5] = ["select-object", "select", "head", "tail", "out-string"];
const COMPOUND: [char; 11] = [';', '&', '>', '<', '`', '$', '(', ')', '{', '}', '\n'];
const READ_FLAGS: [&str; 6] = [
    "-path",
    "-literalpath",
    "-totalcount",
    "-head",
    "-n",
    "-first",
];
const SEARCH_FLAGS: [&str; 5] = ["-pattern", "-path", "/s", "/i", "/n"];
const LIST_FLAGS: [&str; 5] = ["-name", "-force", "-path", "-literalpath", "/b"];
const READ_LIMIT_BYTES: u64 = 10 * 1024 * 1024;
const SEARCH_LIMIT_BYTES: u64 = 2 * 1024 * 1024;

const READ_HINT: &str = "Use read_file with the path instead; offset and limit pick the lines, and a range already read is not sent again.";
const SEARCH_HINT: &str = "Use grep with pattern, path and include instead.";
const LIST_HINT: &str = "Use list_dir for one folder or glob for a pattern instead.";

pub(crate) fn refusal(command: &str, root: &Path, shell: Shell) -> Option<String> {
    plain_read_hint(command, root, shell)
        .map(|hint| format!("this command only reads project files, so it was not run. {hint}"))
}

fn plain_read_hint(command: &str, root: &Path, shell: Shell) -> Option<&'static str> {
    if command.contains(COMPOUND) || command.contains('\r') {
        return None;
    }
    let stages = split_stages(command)?;
    let (first, rest) = stages.split_first()?;
    let program = first.first()?;
    let flags: Vec<String> = first[1..]
        .iter()
        .filter(|token| is_flag(token))
        .map(|token| token.to_ascii_lowercase())
        .collect();
    let operands: Vec<&str> = first[1..]
        .iter()
        .map(String::as_str)
        .filter(|token| !is_flag(token) && !token.chars().all(|ch| ch.is_ascii_digit()))
        .collect();
    let slicing_only = rest.iter().all(|stage| {
        stage
            .first()
            .is_some_and(|program| is_one_of(program, &SLICERS))
    });
    if is_one_of(program, &READERS) && !(shell == Shell::Bash && is_one_of(program, &["type"])) {
        return (slicing_only
            && flags.iter().all(|flag| is_read_flag(flag))
            && !operands.is_empty()
            && operands.iter().all(|path| is_readable_text(root, path)))
        .then_some(READ_HINT);
    }
    if is_one_of(program, &SEARCHERS) {
        return (slicing_only
            && flags.iter().all(|flag| is_search_flag(program, flag))
            && operands.len() >= 2
            && operands[1..].iter().all(|path| is_searchable(root, path)))
        .then_some(SEARCH_HINT);
    }
    if is_one_of(program, &LISTERS) {
        let names_only = !is_one_of(program, &["dir"]) || flags.iter().any(|flag| flag == "/b");
        return (rest.is_empty()
            && names_only
            && flags.iter().all(|flag| is_list_flag(program, flag))
            && operands.iter().all(|path| exists_in_project(root, path)))
        .then_some(LIST_HINT);
    }
    None
}

fn is_one_of(program: &str, names: &[&str]) -> bool {
    let program = program.to_ascii_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    names.contains(&program)
}

fn is_flag(token: &str) -> bool {
    (token.len() > 1 && token.starts_with('-'))
        || (token.starts_with('/') && (token.len() <= 3 || token.contains(':')))
}

fn is_read_flag(flag: &str) -> bool {
    READ_FLAGS.contains(&flag) || flag[1..].chars().all(|ch| ch.is_ascii_digit())
}

fn is_search_flag(program: &str, flag: &str) -> bool {
    if is_one_of(program, &["grep"]) {
        return flag.starts_with('-')
            && !flag.starts_with("--")
            && flag[1..].chars().all(|ch| "rnih".contains(ch));
    }
    SEARCH_FLAGS.contains(&flag)
}

fn is_list_flag(program: &str, flag: &str) -> bool {
    if is_one_of(program, &["ls"]) {
        return flag.starts_with('-')
            && !flag.starts_with("--")
            && flag[1..].chars().all(|ch| "aA1".contains(ch));
    }
    LIST_FLAGS.contains(&flag)
}

fn is_readable_text(root: &Path, token: &str) -> bool {
    if token.contains(['*', '?']) {
        return false;
    }
    let Ok(path) = resolve(root, token) else {
        return false;
    };
    let Ok(metadata) = std::fs::metadata(&path) else {
        return false;
    };
    metadata.is_file()
        && metadata.len() <= READ_LIMIT_BYTES
        && std::fs::read(&path).is_ok_and(|bytes| std::str::from_utf8(&bytes).is_ok())
}

fn is_searchable(root: &Path, token: &str) -> bool {
    if token.contains(['*', '?']) {
        return exists_in_project(root, token);
    }
    resolve(root, token)
        .ok()
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|metadata| metadata.is_dir() || metadata.len() <= SEARCH_LIMIT_BYTES)
}

fn exists_in_project(root: &Path, token: &str) -> bool {
    if token.contains(['*', '?']) {
        let parent = token
            .rfind(['/', '\\'])
            .map_or(".", |index| &token[..index.max(1)]);
        return resolve(root, parent).is_ok_and(|path| path.is_dir());
    }
    resolve(root, token).is_ok_and(|path| path.exists())
}

fn split_stages(command: &str) -> Option<Vec<Vec<String>>> {
    let mut stages = Vec::new();
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut pending = false;
    for ch in command.chars() {
        match quote {
            Some(open) if ch == open => quote = None,
            None if ch == '\'' || ch == '"' => {
                quote = Some(ch);
                pending = true;
            }
            None if ch.is_whitespace() || ch == '|' => {
                if pending || !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    pending = false;
                }
                if ch == '|' {
                    if tokens.is_empty() {
                        return None;
                    }
                    stages.push(std::mem::take(&mut tokens));
                }
            }
            Some(_) | None => current.push(ch),
        }
    }
    if quote.is_some() {
        return None;
    }
    if pending || !current.is_empty() {
        tokens.push(current);
    }
    if tokens.is_empty() {
        return None;
    }
    stages.push(tokens);
    Some(stages)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{LIST_HINT, READ_HINT, SEARCH_HINT, plain_read_hint};
    use crate::Shell;

    fn project() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "bh-shell-reads-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src").join("a.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("notes.txt"), "text\n").unwrap();
        let mut wide: Vec<u8> = vec![0xff, 0xfe];
        wide.extend("hi".encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(root.join("wide.txt"), wide).unwrap();
        root
    }

    fn hint(root: &std::path::Path, command: &str) -> Option<&'static str> {
        plain_read_hint(command, root, Shell::Pwsh)
    }

    #[test]
    fn plain_file_reads_are_pointed_at_read_file() {
        let root = project();
        for command in [
            "cat src/a.rs",
            "type notes.txt",
            "Get-Content src\\a.rs",
            "Get-Content -Path src/a.rs -TotalCount 40",
            "gc 'notes.txt'",
            "head -n 20 src/a.rs",
            "head -20 notes.txt",
            "Get-Content src/a.rs | Select-Object -First 30",
            "cat src/a.rs | head -n 5",
        ] {
            assert_eq!(hint(&root, command), Some(READ_HINT), "{command}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn plain_searches_and_name_listings_are_pointed_at_grep_and_list_tools() {
        let root = project();
        for command in [
            "Select-String -Pattern main src/a.rs",
            "findstr /s /i main src\\*.rs",
            "grep -rn main src",
            "grep \"a|b\" notes.txt",
        ] {
            assert_eq!(hint(&root, command), Some(SEARCH_HINT), "{command}");
        }
        for command in [
            "Get-ChildItem",
            "ls",
            "ls -a src",
            "dir /b src",
            "gci -Name src",
        ] {
            assert_eq!(hint(&root, command), Some(LIST_HINT), "{command}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn reads_that_the_file_tools_cannot_fully_replace_are_left_alone() {
        let root = project();
        for command in [
            "tail -f notes.txt",
            "tail -20 notes.txt",
            "Get-Content notes.txt -Wait",
            "Get-Content notes.txt -Tail 20",
            "Get-Content notes.txt -Encoding Unicode",
            "Get-Content notes.txt -Raw",
            "Get-Content notes.txt -AsByteStream",
            "Get-Content src/*.rs",
            "cat wide.txt",
            "ls -l src",
            "ls -la",
            "dir",
            "dir src",
            "dir src",
            "Get-ChildItem src | Select-Object Name, Length, LastWriteTime",
            "Get-ChildItem -Recurse src",
            "gci | Select-Object Length",
            "grep -c main src/a.rs",
            "Select-String -Pattern main src/a.rs -CaseSensitive",
        ] {
            assert_eq!(hint(&root, command), None, "{command}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_file_over_the_read_limit_is_left_to_the_shell() {
        let root = project();
        let big = std::fs::File::create(root.join("big.txt")).unwrap();
        big.set_len(11 * 1024 * 1024).unwrap();
        assert_eq!(hint(&root, "cat big.txt"), None);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn commands_that_do_real_work_are_never_redirected() {
        let root = project();
        for command in [
            "cargo test --workspace",
            "git diff src/a.rs",
            "graphify query \"find main\" --budget 1800",
            "cat src/a.rs | wc -l",
            "cat src/a.rs | grep main",
            "Get-Content src/a.rs | ForEach-Object { $_ }",
            "cat src/a.rs > copy.txt",
            "cat src/a.rs && cargo build",
            "cat src/a.rs; cargo build",
            "cat missing.txt",
            "cat ../outside.txt",
            "grep main",
            "grep main missing.rs",
            "ls missing",
            "echo hello",
            "grep \"unterminated src/a.rs",
            "cat src/a.rs || echo none",
            "Get-Content $env:USERPROFILE\\notes.txt",
            "",
        ] {
            assert_eq!(hint(&root, command), None, "{command}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn type_in_bash_is_the_builtin_and_is_left_alone() {
        let root = project();
        assert_eq!(plain_read_hint("type notes.txt", &root, Shell::Bash), None);
        assert_eq!(
            plain_read_hint("type notes.txt", &root, Shell::Cmd),
            Some(READ_HINT)
        );
        std::fs::remove_dir_all(root).ok();
    }
}
