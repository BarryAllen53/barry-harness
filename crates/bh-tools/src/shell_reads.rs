use std::path::{Path, PathBuf};

use crate::{Shell, guard::resolve};

const READERS: [&str; 7] = ["cat", "type", "get-content", "gc", "head", "tail", "more"];
const SEARCHERS: [&str; 5] = ["select-string", "sls", "findstr", "grep", "rg"];
const LISTERS: [&str; 5] = ["get-childitem", "gci", "ls", "dir", "tree"];
const NAVIGATORS: [&str; 8] = [
    "cd",
    "chdir",
    "set-location",
    "sl",
    "pushd",
    "popd",
    "push-location",
    "pop-location",
];
const SLICERS: [&str; 14] = [
    "select-object",
    "select",
    "out-string",
    "sort-object",
    "group-object",
    "measure-object",
    "format-table",
    "format-list",
    "where-object",
    "convertto-json",
    "convertfrom-json",
    "wc",
    "sort",
    "uniq",
];
const SHELLS: [&str; 8] = [
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
    "bash",
    "sh",
];
const PATH_VALUE_FLAGS: [&str; 2] = ["-path", "-literalpath"];
const VALUE_FLAGS: [&str; 25] = [
    "-pattern",
    "-encoding",
    "-totalcount",
    "-tail",
    "-head",
    "-n",
    "-first",
    "-last",
    "-context",
    "-filter",
    "-include",
    "-exclude",
    "-credential",
    "-delimiter",
    "-readcount",
    "-erroraction",
    "-warningaction",
    "-informationaction",
    "-outvariable",
    "-pipelinevariable",
    "-property",
    "-skip",
    "-index",
    "-e",
    "-depth",
];
const METADATA_PROPERTIES: [&str; 9] = [
    "length",
    "lastwritetime",
    "creationtime",
    "lastaccesstime",
    "mode",
    "attributes",
    "linktype",
    "target",
    "versioninfo",
];

const READ_HINT: &str = "Use read_file with the path instead; offset and limit pick the lines, and a range already read is not sent again.";
const SEARCH_HINT: &str = "Use grep with pattern, path and include instead.";
const LIST_HINT: &str =
    "Use list_dir for one folder, glob for a pattern or tree for a recursive layout instead.";

pub(crate) fn refusal(
    command: &str,
    root: &Path,
    folder: Option<&Path>,
    shell: Shell,
) -> Option<String> {
    let place = Place {
        root,
        folder: folder.unwrap_or(root).to_path_buf(),
    };
    analyze(without_formatting(command), &place, shell, 0).map(|hint| {
        format!("this command only reads or lists project files, so it was not run. {hint}")
    })
}

#[derive(Clone)]
struct Place<'a> {
    root: &'a Path,
    folder: PathBuf,
}

impl Place<'_> {
    fn resolve(&self, raw: &str) -> Option<PathBuf> {
        let named = Path::new(raw);
        if named.is_absolute() || self.folder == self.root {
            return resolve(self.root, raw).ok();
        }
        resolve(self.root, &self.folder.join(named).to_string_lossy()).ok()
    }

    fn enter(&mut self, arguments: &[String], shell: Shell) -> bool {
        let named = operands(arguments, shell);
        let [folder] = named.as_slice() else {
            return named.is_empty();
        };
        match self.resolve(folder).filter(|folder| folder.is_dir()) {
            Some(folder) => {
                self.folder = folder;
                true
            }
            None => false,
        }
    }
}

const FORMATTING: [&str; 19] = [
    "_",
    "path",
    "filename",
    "line",
    "linenumber",
    "trim",
    "trimstart",
    "trimend",
    "tostring",
    "substring",
    "math",
    "min",
    "length",
    "f",
    "context",
    "precontext",
    "postcontext",
    "system",
    "matches",
];

fn without_formatting(command: &str) -> &str {
    let trimmed = command.trim_end();
    let Some(inner) = trimmed.strip_suffix('}') else {
        return command;
    };
    let Some((stage, block)) = inner.match_indices('{').rev().find_map(|(at, _)| {
        let head = inner[..at].trim_end();
        let name = head.rsplit(['|', ' ']).next().unwrap_or_default();
        if !["foreach-object", "foreach", "%"].contains(&name.to_ascii_lowercase().as_str()) {
            return None;
        }
        let stage = head[..head.len() - name.len()]
            .trim_end()
            .strip_suffix('|')?;
        Some((stage, &inner[at + 1..]))
    }) else {
        return command;
    };
    let mut bare = String::new();
    let mut quote = None;
    for letter in block.chars() {
        match quote {
            Some(open) if letter == open => quote = None,
            Some(_) => {
                if letter == '$' {
                    return command;
                }
            }
            None if matches!(letter, '"' | '\'') => quote = Some(letter),
            None => bare.push(letter),
        }
    }
    let only_formats = quote.is_none()
        && bare.contains("$_")
        && !bare.contains(['=', ';', '|', '&', '>', '<'])
        && bare
            .split(|letter: char| !letter.is_alphanumeric() && letter != '_')
            .filter(|word| !word.is_empty())
            .all(|word| {
                word.chars().all(|letter| letter.is_ascii_digit())
                    || FORMATTING.contains(&word.to_ascii_lowercase().as_str())
            });
    if only_formats {
        &command[..stage.len()]
    } else {
        command
    }
}

fn analyze(command: &str, start: &Place<'_>, shell: Shell, depth: usize) -> Option<&'static str> {
    if depth > 3 {
        return None;
    }
    let stages = split_stages(command)?;
    let mut place = start.clone();
    let root = &mut place;
    let mut found = None;
    for (index, stage) in stages.iter().enumerate() {
        if let Some(inner) = shell_wrapper(stage) {
            if let Some(hint) = analyze(&inner, root, shell, depth + 1) {
                found = found.or(Some(hint));
                continue;
            }
            return None;
        }
        match classify(stage, root, shell, index > 0) {
            Stage::Other => return None,
            Stage::Read => found = found.or(Some(READ_HINT)),
            Stage::Search => found = found.or(Some(SEARCH_HINT)),
            Stage::List => found = found.or(Some(LIST_HINT)),
            Stage::Slice => {}
            Stage::Navigate => {
                let first = usize::from(stage.first().is_some_and(|token| token == "&"));
                if !root.enter(&stage[first + 1..], shell) {
                    return None;
                }
            }
        }
    }
    found
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Read,
    Search,
    List,
    Slice,
    Navigate,
    Other,
}

fn classify(stage: &[String], root: &Place<'_>, shell: Shell, piped: bool) -> Stage {
    let start = usize::from(stage.first().is_some_and(|token| token == "&"));
    let Some(program) = stage.get(start) else {
        return Stage::Other;
    };
    let program = normalize(program);
    let arguments = &stage[start + 1..];
    if is_one_of(&program, &NAVIGATORS) {
        return Stage::Navigate;
    }
    if is_one_of(&program, &READERS) {
        return read_stage(arguments, &program, root, shell, piped);
    }
    if is_one_of(&program, &SEARCHERS) {
        return search_stage(arguments, &program, root, shell, piped);
    }
    if is_one_of(&program, &LISTERS) {
        return list_stage(arguments, &program, root, shell);
    }
    if is_one_of(&program, &SLICERS) {
        return slice_stage(arguments, &program);
    }
    Stage::Other
}

fn read_stage(
    arguments: &[String],
    program: &str,
    root: &Place<'_>,
    shell: Shell,
    piped: bool,
) -> Stage {
    let lower: Vec<String> = arguments.iter().map(|token| token.to_lowercase()).collect();
    if lower.iter().any(|token| {
        matches!(
            token.as_str(),
            "-f" | "-wait" | "-follow" | "--follow" | "-asbytestream"
        )
    }) {
        return Stage::Other;
    }
    if let Some(encoding) = value_after(arguments, "-encoding")
        && !matches!(
            encoding.to_lowercase().as_str(),
            "utf8" | "utf-8" | "default" | ""
        )
    {
        return Stage::Other;
    }
    if program == "type" && shell == Shell::Bash {
        return Stage::Other;
    }
    let operands = operands(arguments, shell);
    if operands.is_empty() {
        return if piped { Stage::Read } else { Stage::Other };
    }
    if operands
        .iter()
        .all(|operand| is_readable_text(root, operand))
    {
        Stage::Read
    } else {
        Stage::Other
    }
}

fn search_stage(
    arguments: &[String],
    program: &str,
    root: &Place<'_>,
    shell: Shell,
    piped: bool,
) -> Stage {
    let (pattern, paths) = search_parts(arguments, program, shell);
    let Some(pattern) = pattern else {
        return Stage::Other;
    };
    if pattern.is_empty() {
        return Stage::Other;
    }
    if paths.is_empty() {
        let defaults_to_project = matches!(program, "grep" | "rg" | "findstr");
        return if piped || defaults_to_project {
            Stage::Search
        } else {
            Stage::Other
        };
    }
    if paths.iter().all(|path| is_searchable(root, path)) {
        Stage::Search
    } else {
        Stage::Other
    }
}

fn list_stage(arguments: &[String], program: &str, root: &Place<'_>, shell: Shell) -> Stage {
    if program == "ls"
        && arguments
            .iter()
            .any(|token| token.starts_with('-') && token.to_lowercase().contains('l'))
    {
        return Stage::Other;
    }
    if program == "dir"
        && !arguments
            .iter()
            .any(|token| token.eq_ignore_ascii_case("/b"))
    {
        return Stage::Other;
    }
    let mut paths = operands(arguments, shell);
    if paths.is_empty() {
        paths.push(".".to_owned());
    }
    if paths.iter().all(|path| exists_in_project(root, path)) {
        Stage::List
    } else {
        Stage::Other
    }
}

fn slice_stage(arguments: &[String], program: &str) -> Stage {
    if program == "select-object" || program == "select" {
        for token in arguments {
            let lower = token.to_lowercase();
            if lower == "-expandproperty" {
                return Stage::Other;
            }
            if METADATA_PROPERTIES
                .iter()
                .any(|property| lower.contains(property))
            {
                return Stage::Other;
            }
        }
    }
    Stage::Slice
}

fn search_parts(
    arguments: &[String],
    program: &str,
    shell: Shell,
) -> (Option<String>, Vec<String>) {
    if program == "select-string" || program == "sls" {
        let pattern = value_after(arguments, "-pattern")
            .map(str::to_owned)
            .or_else(|| operands(arguments, shell).first().cloned());
        let mut paths = path_values(arguments);
        if paths.is_empty() {
            let operands = operands(arguments, shell);
            let skip = usize::from(
                pattern
                    .as_ref()
                    .is_some_and(|pattern| operands.first() == Some(pattern)),
            );
            paths.extend(operands.into_iter().skip(skip));
        }
        return (pattern, paths);
    }
    if program == "grep" || program == "rg" {
        let pattern = value_after(arguments, "-e")
            .map(str::to_owned)
            .or_else(|| operands(arguments, shell).first().cloned());
        let mut paths = operands(arguments, shell);
        if pattern.is_some() && !paths.is_empty() {
            paths.remove(0);
        }
        return (pattern, paths);
    }
    let operands = operands(arguments, shell);
    if operands.is_empty() {
        return (None, Vec::new());
    }
    (Some(operands[0].clone()), operands[1..].to_vec())
}

fn shell_wrapper(stage: &[String]) -> Option<String> {
    let program = stage.first()?.to_lowercase();
    if !SHELLS.contains(&program.as_str()) {
        return None;
    }
    let switch = stage.iter().position(|token| {
        matches!(
            token.to_lowercase().as_str(),
            "/c" | "-c" | "-command" | "--command" | "-lc"
        )
    })?;
    let inner = stage[switch + 1..].join(" ");
    (!inner.is_empty()).then_some(inner)
}

fn operands(arguments: &[String], shell: Shell) -> Vec<String> {
    let mut found = Vec::new();
    let mut index = 0;
    let mut literal = false;
    while index < arguments.len() {
        let token = &arguments[index];
        if literal {
            found.push(token.clone());
            index += 1;
            continue;
        }
        if token == "--" {
            literal = true;
            index += 1;
            continue;
        }
        let lower = token.to_lowercase();
        if is_flag(token, shell) {
            if PATH_VALUE_FLAGS.contains(&lower.as_str()) {
                if let Some(value) = arguments.get(index + 1) {
                    found.push(value.clone());
                }
                index += 2;
                continue;
            }
            if VALUE_FLAGS.contains(&lower.as_str()) {
                index += 2;
                continue;
            }
            index += 1;
            continue;
        }
        if !token.chars().all(|ch| ch.is_ascii_digit()) {
            found.push(token.clone());
        }
        index += 1;
    }
    found
}

fn path_values(arguments: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < arguments.len() {
        if PATH_VALUE_FLAGS.contains(&arguments[index].to_lowercase().as_str())
            && let Some(value) = arguments.get(index + 1)
        {
            found.push(value.clone());
            index += 2;
            continue;
        }
        index += 1;
    }
    found
}

fn value_after<'a>(arguments: &'a [String], flag: &str) -> Option<&'a str> {
    arguments
        .iter()
        .position(|token| token.eq_ignore_ascii_case(flag))
        .and_then(|index| arguments.get(index + 1))
        .map(String::as_str)
}

fn is_flag(token: &str, _shell: Shell) -> bool {
    token.starts_with('-') || (token.starts_with('/') && (token.len() <= 3 || token.contains(':')))
}

fn is_readable_text(root: &Place<'_>, token: &str) -> bool {
    if token.contains(['*', '?', '$', '%']) {
        return false;
    }
    let Some(path) = root.resolve(token) else {
        return false;
    };
    let Ok(metadata) = std::fs::metadata(&path) else {
        return false;
    };
    metadata.is_file()
        && metadata.len() <= 10 * 1024 * 1024
        && std::fs::read(&path).is_ok_and(|bytes| std::str::from_utf8(&bytes).is_ok())
}

fn is_searchable(root: &Place<'_>, token: &str) -> bool {
    if token.contains(['$', '%']) {
        return false;
    }
    if token.contains(['*', '?']) {
        return exists_in_project(root, token);
    }
    root.resolve(token)
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|metadata| metadata.is_dir() || metadata.len() <= 2 * 1024 * 1024)
}

fn exists_in_project(root: &Place<'_>, token: &str) -> bool {
    if token.contains(['$', '%']) {
        return false;
    }
    if token.contains(['*', '?']) {
        let parent = token
            .rfind(['/', '\\'])
            .map_or(".", |index| &token[..index.max(1)]);
        return root.resolve(parent).is_some_and(|path| path.is_dir());
    }
    root.resolve(token).is_some_and(|path| path.exists())
}

fn split_stages(command: &str) -> Option<Vec<Vec<String>>> {
    if command.contains(['>', '<', '`', '$', '\n', '\r', '{', '}']) {
        return None;
    }
    let mut stages = Vec::new();
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut pending = false;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(open) = quote {
            if ch == '\\' && open == '"' && chars.peek() == Some(&'"') {
                chars.next();
                current.push('"');
                pending = true;
                continue;
            }
            if ch == open {
                quote = None;
                pending = true;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                pending = true;
            }
            ';' | '|' | '&' => {
                if pending || !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    pending = false;
                }
                if !tokens.is_empty() {
                    stages.push(std::mem::take(&mut tokens));
                }
            }
            _ if ch.is_whitespace() => {
                if pending || !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                    pending = false;
                }
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return None;
    }
    if pending || !current.is_empty() {
        tokens.push(current);
    }
    if !tokens.is_empty() {
        stages.push(tokens);
    }
    if stages.is_empty() {
        None
    } else {
        Some(stages)
    }
}

fn normalize(program: &str) -> String {
    let program = program.to_lowercase();
    program.strip_suffix(".exe").unwrap_or(&program).to_owned()
}

fn is_one_of(program: &str, names: &[&str]) -> bool {
    names.contains(&program)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{LIST_HINT, READ_HINT, SEARCH_HINT, refusal};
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

    fn hint(root: &std::path::Path, command: &str) -> Option<String> {
        refusal(command, root, None, Shell::Pwsh)
    }

    fn assert_refused(root: &std::path::Path, command: &str, expected: &str) {
        let message = hint(root, command).unwrap_or_else(|| panic!("{command} was allowed"));
        assert!(message.contains(expected), "{command}: {message}");
    }

    fn assert_allowed(root: &std::path::Path, command: &str) {
        assert!(hint(root, command).is_none(), "{command} was refused");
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
            "tail -n 20 notes.txt",
            "Get-Content src/a.rs -Raw",
            "Get-Content src/a.rs -Tail 20",
            "Get-Content src/a.rs | Select-Object -First 30",
            "cat src/a.rs | head -n 5",
            "cat src/a.rs | wc -l",
            "cmd /c \"type notes.txt\"",
            "powershell -Command \"Get-Content src/a.rs\"",
        ] {
            assert_refused(&root, command, READ_HINT);
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn plain_searches_and_name_listings_are_pointed_at_grep_and_list_tools() {
        let root = project();
        for command in [
            "Select-String -Pattern main src/a.rs",
            "Select-String -Pattern main -Path src/a.rs -CaseSensitive",
            "findstr /s /i main src\\*.rs",
            "grep -rn main src",
            "grep main",
            "rg main",
            "grep \"a|b\" notes.txt",
        ] {
            assert_refused(&root, command, SEARCH_HINT);
        }
        for command in [
            "Get-ChildItem",
            "ls",
            "ls -a src",
            "dir /b src",
            "gci -Name src",
            "Get-ChildItem -Recurse",
            "Get-ChildItem | Select-Object Name",
            "Get-ChildItem | Select-Object -First 10",
            "tree src",
        ] {
            assert_refused(&root, command, LIST_HINT);
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn listings_that_need_metadata_or_commands_that_do_real_work_are_left_alone() {
        let root = project();
        for command in [
            "ls -l src",
            "ls -la",
            "dir",
            "dir src",
            "Get-ChildItem src | Select-Object Name, Length, LastWriteTime",
            "Get-ChildItem | Select-Object Length",
            "cargo test --workspace",
            "git diff src/a.rs",
            "graphify query \"find main\" --budget 1800",
            "cat src/a.rs | ForEach-Object { node $_ }",
            "cat src/a.rs > copy.txt",
            "cat src/a.rs && cargo build",
            "cat src/a.rs; cargo build",
            "cat missing.txt",
            "cat ../outside.txt",
            "cat wide.txt",
            "cat src/*.rs",
            "Get-Content $env:USERPROFILE\\notes.txt",
            "Get-Content notes.txt -Encoding Unicode",
            "Get-Content notes.txt -AsByteStream",
            "tail -f notes.txt",
            "echo hello",
            "grep \"unterminated src/a.rs",
            "cat src/a.rs || echo none",
            "",
        ] {
            assert_allowed(&root, command);
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_folder_change_and_a_formatted_result_do_not_hide_a_read() {
        let root = project();
        for command in [
            "cd src; Get-Content a.rs",
            "Set-Location src; Select-String -Path a.rs -Pattern main",
            "cd src; Select-String -Path a.rs -Pattern main | Select-Object -First 5 | ForEach-Object { '{0}: {1}' -f $_.LineNumber, $_.Line.Trim() }",
            "Select-String -Path src/a.rs -Pattern main | % { $_.Line }",
        ] {
            assert!(hint(&root, command).is_some(), "{command} was allowed");
        }
        for command in [
            "cd src; Get-Content notes.txt",
            "cd missing; Get-Content notes.txt",
            "cd src; cargo test",
            "Get-Content notes.txt | ForEach-Object { Remove-Item $_ }",
            "Get-Content notes.txt | ForEach-Object { \"$(Remove-Item x)\" }",
            "Get-Content notes.txt | ForEach-Object { $_.Trim() > other.txt }",
        ] {
            assert_allowed(&root, command);
        }
        assert!(refusal("cat a.rs", &root, Some(&root.join("src")), Shell::Pwsh).is_some());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn type_in_bash_is_the_builtin_and_is_left_alone() {
        let root = project();
        assert!(refusal("type notes.txt", &root, None, Shell::Bash).is_none());
        assert!(refusal("type notes.txt", &root, None, Shell::Cmd).is_some());
        std::fs::remove_dir_all(root).ok();
    }
}
