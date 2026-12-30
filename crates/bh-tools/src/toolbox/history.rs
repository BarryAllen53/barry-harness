use std::collections::BTreeMap;

use serde_json::Value;

use super::{Entry, Run, ToolContext, clip, count, invalid, limit, ranked, report, size, tool};
use crate::{
    flag_arg,
    git::{pathspec, safe_range},
    guard::ToolError,
    optional_string, string_arg,
};

type Argv = Result<Vec<String>, ToolError>;

macro_rules! git {
    ($action:literal, $about:literal, $fields:literal, $build:expr, $accepts:literal, $show:expr) => {
        tool!(Read "git_history" $action, $about, $fields, Run::Git { build: $build, accepts: $accepts, show: $show })
    };
}
macro_rules! compare {
    ($action:literal, $about:literal, $fields:literal, $build:expr, $accepts:literal, $show:expr) => {
        tool!(Read "git_compare" $action, $about, $fields, Run::Git { build: $build, accepts: $accepts, show: $show })
    };
}

pub(super) const TOOLS: &[Entry] = &[
    git!(
        "hotspots",
        "Rank files by how often and how much they change. Bugs gather there.",
        "since s Start such as 6 months ago, default 1 year ago; path s Folder; limit i Most rows, default 30",
        hotspots,
        0,
        show_hotspots
    ),
    git!(
        "owners",
        "Show who wrote most of a file or folder and how much depends on one person.",
        "since s Start, default all history; path s File or folder; limit i Most rows, default 30",
        owners,
        0,
        show_owners
    ),
    git!(
        "coupling",
        "Find files that usually change in the same commit, to see what a change may have missed.",
        "since s Start, default 1 year ago; file s Only pairs with this file; limit i Most rows, default 30",
        coupling,
        0,
        show_coupling
    ),
    git!(
        "search_code",
        "Find the commits that added or removed a piece of text.",
        "text* s Text to look for; regex b Treat text as a pattern; path s File or folder; limit i Most commits, default 30",
        search_code,
        0,
        plain
    ),
    git!(
        "search_messages",
        "Find commits by words in their message.",
        "text* s Text to look for; path s File or folder; limit i Most commits, default 30",
        search_messages,
        0,
        plain
    ),
    git!(
        "line_history",
        "Show how a line range changed over time.",
        "path* s File; start* i First line; end* i Last line; limit i Most commits, default 5",
        line_history,
        0,
        plain
    ),
    git!(
        "file_at",
        "Read a file as it was at a commit, tag or branch.",
        "path* s File; revision* s Commit, tag or branch",
        file_at,
        0,
        plain
    ),
    git!(
        "deleted_files",
        "List deleted files with the commit that removed them.",
        "since s Start, default all history; path s Folder; limit i Most rows, default 50",
        deleted,
        0,
        show_named
    ),
    git!(
        "renames",
        "List renamed and moved files.",
        "since s Start, default all history; path s Folder; limit i Most rows, default 50",
        renames,
        0,
        show_limited
    ),
    git!(
        "contributors",
        "Rank people by number of commits.",
        "since s Start, default all history; path s Folder; limit i Most rows, default 30",
        contributors,
        0,
        show_limited
    ),
    git!(
        "rhythm",
        "Show commits per month, to see active and quiet periods.",
        "since s Start, default 2 years ago; path s Folder",
        rhythm,
        0,
        show_rhythm
    ),
    git!(
        "first_seen",
        "Find the commit that created a file, following renames.",
        "path* s File",
        first_seen,
        0,
        plain
    ),
    git!(
        "reflog",
        "List recent positions of HEAD, to recover lost commits.",
        "limit i Most rows, default 30",
        reflog,
        0,
        plain
    ),
    git!(
        "release_notes",
        "Group commits between two points by kind, ready for a changelog.",
        "from* s Older tag or commit; to s Newer point, default HEAD",
        release_notes,
        0,
        show_notes
    ),
    compare!(
        "branches",
        "Show which commits are only on one of two branches.",
        "left* s First branch; right s Second branch, default HEAD; limit i Most rows, default 60",
        branches,
        0,
        show_branches
    ),
    compare!(
        "conflicts",
        "Predict merge conflicts between two branches without touching the working tree.",
        "left* s Branch to merge; right s Branch to merge into, default HEAD",
        conflicts,
        1,
        show_conflicts
    ),
    compare!(
        "functions",
        "List the functions and sections changed since a commit or branch.",
        "base s Commit or branch, default HEAD; path s File or folder; limit i Most rows, default 100",
        functions,
        0,
        show_functions
    ),
    compare!(
        "whitespace",
        "Find trailing spaces and leftover conflict markers in a change.",
        "base s Commit or branch, default HEAD",
        whitespace,
        2,
        plain
    ),
    compare!(
        "unpushed",
        "List local commits that no remote has.",
        "limit i Most rows, default 60",
        unpushed,
        0,
        plain
    ),
    compare!(
        "stale_branches",
        "List local branches by age of their last commit, oldest first.",
        "limit i Most rows, default 40",
        |_, _| Ok(words(&[
            "for-each-ref",
            "--sort=committerdate",
            "--format=%(committerdate:short) %(refname:short) %(upstream:track) %(authorname): %(subject)",
            "refs/heads",
        ])),
        0,
        show_limited
    ),
    compare!(
        "merged_branches",
        "List local branches already contained in a branch.",
        "base s Branch, default HEAD",
        merged,
        0,
        plain
    ),
    compare!(
        "ignored_by",
        "Explain which ignore rule hides a path.",
        "path* s File or folder",
        ignored,
        1,
        show_ignored
    ),
    compare!(
        "submodules",
        "Show submodules and the commits they point to.",
        "",
        |_, _| Ok(words(&["submodule", "status", "--recursive"])),
        0,
        plain
    ),
    compare!(
        "describe",
        "Name the current commit by the nearest tag and show whether files changed.",
        "",
        |_, _| Ok(words(&[
            "describe", "--tags", "--always", "--dirty", "--long",
        ])),
        0,
        plain
    ),
    compare!(
        "rebased",
        "Compare two versions of a branch commit by commit, for example before and after a rebase.",
        "base* s Common starting point; old* s Old branch end; new* s New branch end",
        rebased,
        0,
        plain
    ),
    compare!(
        "large_files",
        "Rank tracked files by stored size.",
        "revision s Commit or branch, default HEAD; limit i Most rows, default 30",
        large,
        0,
        show_large
    ),
    compare!(
        "unresolved",
        "List files that still have merge conflicts.",
        "",
        |_, _| Ok(words(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--name-only",
            "--diff-filter=U",
        ])),
        0,
        plain
    ),
];

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn revision(args: &Value, key: &str) -> Result<String, ToolError> {
    safe_range(
        &optional_string(args, key)?.unwrap_or_else(|| "HEAD".to_owned()),
        key,
    )
}

fn log(context: &ToolContext<'_>, args: &Value, options: &[&str], since: Option<&str>) -> Argv {
    let mut command = words(&["log", "--no-color", "--no-ext-diff"]);
    command.extend(words(options));
    if let Some(since) = optional_string(args, "since")?.or_else(|| since.map(str::to_owned)) {
        command.push(format!("--since={since}"));
    }
    scoped(context, args, command)
}

fn scoped(context: &ToolContext<'_>, args: &Value, mut command: Vec<String>) -> Argv {
    if let Some(path) = optional_string(args, "path")? {
        command.push("--".to_owned());
        command.push(pathspec(context, &path)?);
    }
    Ok(command)
}

fn plain(text: &str, _: &Value) -> String {
    if text.trim().is_empty() {
        "Nothing found.".to_owned()
    } else {
        text.trim_end().to_owned()
    }
}

fn rows(what: &str, rows: &[String], args: &Value, default: usize) -> String {
    report(what, rows, limit(args, default).unwrap_or(default))
}

fn show_limited(text: &str, args: &Value) -> String {
    let found: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    rows("results", &found, args, 50)
}

fn hotspots(context: &ToolContext<'_>, args: &Value) -> Argv {
    log(
        context,
        args,
        &["--no-merges", "--numstat", "--no-renames", "--format="],
        Some("1 year ago"),
    )
}

fn numstat(line: &str) -> Option<(usize, &str)> {
    let mut parts = line.splitn(3, '\t');
    let added = parts.next()?.parse::<usize>().unwrap_or(0);
    let removed = parts.next()?.parse::<usize>().unwrap_or(0);
    Some((added + removed, parts.next()?))
}

fn show_hotspots(text: &str, args: &Value) -> String {
    let mut files: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (lines, name) in text.lines().filter_map(numstat) {
        let entry = files.entry(name).or_default();
        entry.0 += 1;
        entry.1 += lines;
    }
    let found: Vec<String> = ranked(files.iter().map(|(name, (commits, _))| (*name, *commits)))
        .into_iter()
        .map(|(name, commits)| {
            format!("{commits} commits, {} changed lines  {name}", files[name].1)
        })
        .collect();
    rows("changed files, busiest first", &found, args, 30)
}

fn owners(context: &ToolContext<'_>, args: &Value) -> Argv {
    log(
        context,
        args,
        &["--no-merges", "--numstat", "--no-renames", "--format=@%an"],
        None,
    )
}

fn show_owners(text: &str, args: &Value) -> String {
    let mut people: BTreeMap<&str, usize> = BTreeMap::new();
    let mut author = "";
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('@') {
            author = name;
        } else if let Some((lines, _)) = numstat(line) {
            *people.entry(author).or_default() += lines;
        }
    }
    let total = people.values().sum::<usize>().max(1);
    let order = ranked(people);
    let mut covered = 0;
    let mut few = 0;
    for (_, lines) in &order {
        covered += lines;
        few += 1;
        if covered * 2 >= total {
            break;
        }
    }
    let found: Vec<String> = order
        .into_iter()
        .map(|(name, lines)| format!("{}% {name} ({lines} changed lines)", lines * 100 / total))
        .collect();
    format!(
        "{few} people made half of the changes\n{}",
        rows("authors", &found, args, 30)
    )
}

fn coupling(context: &ToolContext<'_>, args: &Value) -> Argv {
    log(
        context,
        args,
        &[
            "--no-merges",
            "--name-only",
            "--no-renames",
            "--format=tformat:@",
        ],
        Some("1 year ago"),
    )
}

fn show_coupling(text: &str, args: &Value) -> String {
    let wanted = args["file"].as_str().map(|file| file.replace('\\', "/"));
    let mut single: BTreeMap<&str, usize> = BTreeMap::new();
    let mut pairs: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for commit in text.split("@\n") {
        let mut names: Vec<&str> = commit.lines().filter(|line| !line.is_empty()).collect();
        names.sort_unstable();
        names.dedup();
        if names.len() > 30 {
            continue;
        }
        for (index, name) in names.iter().enumerate() {
            *single.entry(name).or_default() += 1;
            for other in &names[index + 1..] {
                if wanted
                    .as_deref()
                    .is_none_or(|file| file == *name || file == *other)
                {
                    *pairs.entry((name, other)).or_default() += 1;
                }
            }
        }
    }
    let found: Vec<String> = ranked(pairs.into_iter().filter(|(_, times)| *times > 1))
        .into_iter()
        .map(|((left, right), times)| {
            let share = times * 100 / single[left].min(single[right]).max(1);
            format!("{times} times together ({share}%)  {left}  +  {right}")
        })
        .collect();
    rows("pairs", &found, args, 30)
}

fn search_code(context: &ToolContext<'_>, args: &Value) -> Argv {
    let text = string_arg(args, "text")?;
    if text.is_empty() {
        return Err(invalid("text must not be empty"));
    }
    let flag = if flag_arg(args, "regex") { "-G" } else { "-S" };
    let command = words(&[
        "log",
        "--no-color",
        "--no-ext-diff",
        "--date=short",
        "--format=%h %ad %an: %s",
        "--stat=100",
    ]);
    let mut command = command;
    command.push(format!("{flag}{text}"));
    command.push(format!("--max-count={}", limit(args, 30)?));
    scoped(context, args, command)
}

fn search_messages(context: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&[
        "log",
        "--no-color",
        "-i",
        "--fixed-strings",
        "--date=short",
        "--format=%h %ad %an: %s",
    ]);
    command.push(format!("--grep={}", string_arg(args, "text")?));
    command.push(format!("--max-count={}", limit(args, 30)?));
    scoped(context, args, command)
}

fn line_history(context: &ToolContext<'_>, args: &Value) -> Argv {
    let start = count(args, "start", 1)?.max(1);
    let end = count(args, "end", start)?.max(start);
    let path = pathspec(context, &string_arg(args, "path")?)?;
    let mut command = words(&[
        "log",
        "--no-color",
        "--no-ext-diff",
        "--date=short",
        "--format=commit %h %ad %an: %s",
    ]);
    command.push(format!("--max-count={}", limit(args, 5)?));
    command.push(format!("-L{start},{end}:{path}"));
    Ok(command)
}

fn file_at(context: &ToolContext<'_>, args: &Value) -> Argv {
    let path = pathspec(context, &string_arg(args, "path")?)?;
    Ok(vec![
        "show".to_owned(),
        "--no-color".to_owned(),
        "--no-textconv".to_owned(),
        format!("{}:./{path}", revision(args, "revision")?),
    ])
}

fn deleted(context: &ToolContext<'_>, args: &Value) -> Argv {
    log(
        context,
        args,
        &[
            "--diff-filter=D",
            "--no-renames",
            "--name-only",
            "--date=short",
            "--format=@%h %ad %an: %s",
        ],
        None,
    )
}

fn show_named(text: &str, args: &Value) -> String {
    let mut commit = "";
    let mut found = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        match line.strip_prefix('@') {
            Some(next) => commit = next,
            None => found.push(format!("{line}  ({})", clip(commit))),
        }
    }
    rows("files", &found, args, 50)
}

fn renames(context: &ToolContext<'_>, args: &Value) -> Argv {
    log(
        context,
        args,
        &["--diff-filter=R", "-M", "--name-status", "--format="],
        None,
    )
}

fn contributors(context: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["shortlog", "-sn", "--no-merges"]);
    if let Some(since) = optional_string(args, "since")? {
        command.push(format!("--since={since}"));
    }
    command.push("HEAD".to_owned());
    scoped(context, args, command)
}

fn rhythm(context: &ToolContext<'_>, args: &Value) -> Argv {
    log(
        context,
        args,
        &["--date=format:%Y-%m", "--format=%ad"],
        Some("2 years ago"),
    )
}

fn show_rhythm(text: &str, _: &Value) -> String {
    let mut months: BTreeMap<&str, usize> = BTreeMap::new();
    for month in text.lines().filter(|line| !line.is_empty()) {
        *months.entry(month).or_default() += 1;
    }
    let found: Vec<String> = months
        .into_iter()
        .map(|(month, commits)| format!("{month} {commits}"))
        .collect();
    report("months with commits", &found, 500)
}

fn first_seen(context: &ToolContext<'_>, args: &Value) -> Argv {
    let path = pathspec(context, &string_arg(args, "path")?)?;
    let mut command = words(&[
        "log",
        "--no-color",
        "--diff-filter=A",
        "--follow",
        "--name-only",
        "--date=iso",
        "--format=%h %ad %an: %s",
        "--",
    ]);
    command.push(path);
    Ok(command)
}

fn reflog(_: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["reflog", "--no-color", "--date=iso"]);
    command.push(format!("--max-count={}", limit(args, 30)?));
    Ok(command)
}

fn release_notes(_: &ToolContext<'_>, args: &Value) -> Argv {
    let from = safe_range(&string_arg(args, "from")?, "from")?;
    let mut command = words(&[
        "log",
        "--no-color",
        "--no-merges",
        "--format=%h%x09%an%x09%s",
    ]);
    command.push(format!("{from}..{}", revision(args, "to")?));
    Ok(command)
}

fn show_notes(text: &str, _: &Value) -> String {
    let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(id), Some(_), Some(subject)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let head = subject
            .split([':', '(', '!', ' '])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let breaking = subject.contains("!:") || subject.contains("BREAKING");
        let group = match head.as_str() {
            _ if breaking => "1 Breaking changes",
            "feat" | "feature" | "add" | "added" | "adds" | "let" | "allow" | "support" => {
                "2 Added"
            }
            "fix" | "fixed" | "fixes" | "bugfix" | "repair" | "correct" => "3 Fixed",
            "perf" | "speed" | "improve" | "make" | "update" | "change" | "refactor" => "4 Changed",
            "remove" | "removed" | "drop" | "delete" => "5 Removed",
            "docs" | "doc" | "document" => "6 Documentation",
            _ => "7 Other",
        };
        groups
            .entry(group)
            .or_default()
            .push(format!("- {subject} ({id})"));
    }
    if groups.is_empty() {
        return "No commits in this range.".to_owned();
    }
    groups
        .into_iter()
        .map(|(group, items)| format!("{}\n{}", &group[2..], items.join("\n")))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn branches(_: &ToolContext<'_>, args: &Value) -> Argv {
    let left = safe_range(&string_arg(args, "left")?, "left")?;
    let mut command = words(&[
        "log",
        "--no-color",
        "--left-right",
        "--date=short",
        "--format=%m %h %ad %an: %s",
    ]);
    command.push(format!("{left}...{}", revision(args, "right")?));
    Ok(command)
}

fn show_branches(text: &str, args: &Value) -> String {
    let left = args["left"].as_str().unwrap_or("left");
    let right = args["right"].as_str().unwrap_or("HEAD");
    let side = |mark: char| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.strip_prefix(mark))
            .map(|line| line.trim().to_owned())
            .collect()
    };
    format!(
        "{}\n\n{}",
        rows(&format!("commits only on {left}"), &side('<'), args, 60),
        rows(&format!("commits only on {right}"), &side('>'), args, 60)
    )
}

fn conflicts(_: &ToolContext<'_>, args: &Value) -> Argv {
    let left = safe_range(&string_arg(args, "left")?, "left")?;
    let mut command = words(&["merge-tree", "--write-tree", "--name-only"]);
    command.push(revision(args, "right")?);
    command.push(left);
    Ok(command)
}

fn show_conflicts(text: &str, _: &Value) -> String {
    let rest = text.split_once('\n').map_or("", |(_, rest)| rest).trim();
    if rest.contains("CONFLICT") {
        format!("The merge would conflict in:\n{rest}")
    } else {
        "The merge would be clean.".to_owned()
    }
}

fn functions(context: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&[
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "-U0",
    ]);
    command.push(revision(args, "base")?);
    scoped(context, args, command)
}

fn show_functions(text: &str, args: &Value) -> String {
    let mut file = "";
    let mut places: BTreeMap<(String, String), usize> = BTreeMap::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("+++ ") {
            file = name.strip_prefix("b/").unwrap_or(name);
        } else if line.starts_with("@@ ")
            && let Some((_, place)) = line[3..].split_once("@@")
        {
            let place = place.trim();
            let place = if place.is_empty() {
                "(top of file)"
            } else {
                place
            };
            *places.entry((file.to_owned(), clip(place))).or_default() += 1;
        }
    }
    let found: Vec<String> = places
        .into_iter()
        .map(|((file, place), hunks)| format!("{file}: {place} ({hunks} edits)"))
        .collect();
    rows("changed sections", &found, args, 100)
}

fn whitespace(_: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["diff", "--no-color", "--no-ext-diff", "--check"]);
    command.push(revision(args, "base")?);
    Ok(command)
}

fn unpushed(_: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&[
        "log",
        "--no-color",
        "--branches",
        "--not",
        "--remotes",
        "--date=short",
        "--format=%h %ad %D %s",
    ]);
    command.push(format!("--max-count={}", limit(args, 60)?));
    Ok(command)
}

fn merged(_: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["branch", "--no-color", "--merged"]);
    command.push(revision(args, "base")?);
    Ok(command)
}

fn ignored(context: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["check-ignore", "-v", "--"]);
    command.push(pathspec(context, &string_arg(args, "path")?)?);
    Ok(command)
}

fn show_ignored(text: &str, _: &Value) -> String {
    if text.trim().is_empty() {
        "No ignore rule matches this path.".to_owned()
    } else {
        text.trim_end().to_owned()
    }
}

fn rebased(_: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["range-diff", "--no-color"]);
    for key in ["base", "old", "new"] {
        command.push(safe_range(&string_arg(args, key)?, key)?);
    }
    Ok(command)
}

fn large(_: &ToolContext<'_>, args: &Value) -> Argv {
    let mut command = words(&["ls-tree", "-r", "-l", "--full-tree"]);
    command.push(revision(args, "revision")?);
    Ok(command)
}

fn show_large(text: &str, args: &Value) -> String {
    let mut found: Vec<(u64, &str)> = text
        .lines()
        .filter_map(|line| {
            let (facts, name) = line.split_once('\t')?;
            Some((facts.split_whitespace().last()?.parse().ok()?, name))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let total: u64 = found.iter().map(|row| row.0).sum();
    let found: Vec<String> = found
        .into_iter()
        .map(|(bytes, name)| format!("{}  {name}", size(bytes)))
        .collect();
    format!(
        "{} in total\n{}",
        size(total),
        rows("tracked files, largest first", &found, args, 30)
    )
}
