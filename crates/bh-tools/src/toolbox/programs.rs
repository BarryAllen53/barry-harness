use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    path::Path,
};

use serde_json::Value;

use super::{
    Entry, Outcome, Run, ToolContext, clip, count, existing, failed, fixed, invalid,
    launch::{self, QUICK, capture, last_lines, seconds, text, words},
    limit, report, strings, tool,
};
use crate::{flag_arg, git::safe_range, guard::ToolError, optional_string, string_arg};

pub(super) const TOOLS: &[Entry] = &[
    tool!(Ask "git_history" "bisect", "Find the commit that broke something by running a check on older commits in a separate temporary checkout. Your files are not touched.", "good* s Commit or tag where the check still passed; bad s Commit where it fails, default HEAD; command* s Shell command that fails when the problem is there, run from the project root; seconds i Time limit for the whole search, default 1800", Run::Live),
    tool!(Ask "benchmark" "profile", "Run a Python or Node script under a profiler and rank the functions that took the most time.", "path* s Script, .py or .js; arguments l Arguments for the script; seconds i Time limit, default 300; limit i Most rows, default 25", Run::Live),
    tool!(Read "benchmark" "memory", "Watch the memory of a running process and tell whether it keeps growing, as a leak does. Use the process while this runs.", "pid* i Process ID; samples i Measurements, default 20, at most 100; interval_ms i Time between them, default 1000", Run::Live),
    tool!(Read "system_info" "port_owner", "Show which program listens on a local port.", "port* i Port", Run::Live),
    tool!(Ask "system_info" "stop_port", "End the program that listens on a local port.", "port* i Port; program s Only when the program has this name", Run::Live),
    tool!(Read "git_changes" "hunks", "List the separate changes of a file with numbers, for staging only some of them.", "path* s File; staged b Show staged changes instead", Run::Live),
    tool!(Ask "git_workspace" "stage_hunks", "Stage only some changes of a file, by the numbers from git_changes hunks. Can also unstage them.", "path* s File; numbers* f Change numbers; unstage b Take staged changes back instead", Run::Live),
    tool!(Ask "git_workspace" "delete_branches", "Delete local branches whose work is already merged. Git refuses the others.", "names* l Branches from git_compare merged_branches", Run::Live),
    tool!(Read "github_pr" "threads", "Read the review comments of a pull request as threads with file, line, author and state.", "number* i Pull request; all b Also show resolved threads", Run::Live),
    tool!(Ask "github_pr" "thread_reply", "Answer a review thread of a pull request.", "thread* s Thread id from github_pr threads; body* s Answer", Run::Live),
    tool!(Read "github_actions" "explain_failure", "Show why a workflow run failed: the failed jobs and steps and the lines around the first errors.", "run i Run ID, default the newest failed run; branch s Only the newest failed run of this branch; limit i Most log lines, default 120", Run::Live),
];

pub(super) async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Outcome {
    match name {
        "git_history_bisect" => bisect(context, args).await,
        "benchmark_profile" => profile(context, args).await,
        "benchmark_memory" => memory(context, args).await,
        "system_info_port_owner" => {
            let found = listeners(context, port(args)?).await?;
            let rows: Vec<String> = found
                .iter()
                .map(|(pid, name)| format!("{name}, process {pid}"))
                .collect();
            Ok(report("programs listening on this port", &rows, 20))
        }
        "system_info_stop_port" => stop_port(context, args).await,
        "git_changes_hunks" => {
            let diff = file_diff(context, args, flag_arg(args, "staged")).await?;
            let (_, hunks) = split_hunks(&diff);
            Ok(numbered(&hunks))
        }
        "git_workspace_stage_hunks" => stage(context, args).await,
        "git_workspace_delete_branches" => delete_branches(context, args).await,
        "github_pr_threads" => threads(context, args).await,
        "github_pr_thread_reply" => reply(context, args).await,
        "github_actions_explain_failure" => explain(context, args).await,
        other => Err(invalid(format!("unknown action {other}"))),
    }
}

async fn git(context: &ToolContext<'_>, command: &[&str]) -> Outcome {
    crate::git::capture(context, &words(command), 0).await
}

async fn bisect(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let good = safe_range(&string_arg(args, "good")?, "good")?;
    let bad = safe_range(
        &optional_string(args, "bad")?.unwrap_or_else(|| "HEAD".to_owned()),
        "bad",
    )?;
    let mut ends = Vec::new();
    for end in [&good, &bad] {
        let commit = format!("{end}^{{commit}}");
        let found = git(context, &["rev-parse", "--verify", "--quiet", &commit])
            .await
            .map_err(|_| invalid(format!("{end} is not a commit")))?;
        ends.push(found.trim().to_owned());
    }
    let command = string_arg(args, "command")?;
    if command.trim().is_empty() || command.contains('\0') {
        return Err(invalid("command cannot be blank"));
    }
    let spent = seconds(args, 1_800, 7_200)?;
    let holder = tempfile::tempdir().map_err(|error| failed(error.to_string()))?;
    let checkout = holder.path().join("checkout");
    let place = checkout.display().to_string();
    git(
        context,
        &["worktree", "add", "--detach", "--quiet", &place, &ends[1]],
    )
    .await?;
    let found = search(context, &checkout, (&ends[0], &ends[1]), &command, spent).await;
    let cleaner = ToolContext {
        session: context.session,
        scope: context.scope,
        root: context.root,
        shell: context.shell,
        cancel: tokio_util::sync::CancellationToken::new(),
        output: None,
    };
    let removed = git(&cleaner, &["worktree", "remove", "--force", &place]).await;
    let text = found?;
    Ok(match removed {
        Ok(_) => text,
        Err(error) => format!(
            "{text}\nThe temporary checkout could not be removed: {}. Run git worktree prune later.",
            clip(&error.message)
        ),
    })
}

async fn search(
    context: &ToolContext<'_>,
    checkout: &Path,
    (good, bad): (&str, &str),
    command: &str,
    spent: u64,
) -> Outcome {
    let quiet = |items: &[&str]| words(items);
    let alias = format!("alias.barrycheck=!{command}");
    let check = quiet(&["-c", &alias, "barrycheck"]);
    let at_bad = launch::capture_in(context, checkout, "git", &check, spent).await?;
    if at_bad.code == Some(0) {
        return Err(invalid(format!(
            "the command passes at {bad}, so there is nothing to search. It must fail when the problem is there"
        )));
    }
    let shown = last_lines(at_bad.text.trim(), 15);
    let step = |items: Vec<String>, time: u64| async move {
        let found = launch::capture_in(context, checkout, "git", &items, time).await?;
        if found.code == Some(0) {
            Ok(found.text)
        } else {
            Err(failed(last_lines(found.text.trim(), 40)))
        }
    };
    step(quiet(&["checkout", "--detach", "--quiet", good]), QUICK).await?;
    let at_good = launch::capture_in(context, checkout, "git", &check, spent).await?;
    if at_good.code != Some(0) {
        return Err(invalid(format!(
            "the command also fails at {good}, so that is not a good starting point. A fresh checkout may need a build or install step inside the command.\n{}",
            last_lines(at_good.text.trim(), 25)
        )));
    }
    step(quiet(&["bisect", "start", bad, good]), QUICK).await?;
    let log = step(quiet(&["bisect", "run", "sh", "-c", command]), spent).await?;
    let first = fixed(r"(?m)^([0-9a-f]{7,64}) is the first bad commit")
        .captures(&log)
        .map(|found| found[1].to_owned());
    let Some(first) = first else {
        return Ok(format!(
            "Git could not name one commit:\n{}",
            last_lines(log.trim(), 40)
        ));
    };
    let about = step(
        quiet(&[
            "show",
            "--no-color",
            "--stat",
            "--format=%h %ad %an%n%B",
            "--date=short",
            &first,
        ]),
        QUICK,
    )
    .await?;
    Ok(format!(
        "The first commit with the problem:\n{}\n\nHow the check failed:\n{shown}",
        about.trim()
    ))
}

async fn profile(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let path = existing(context, args, "path")?;
    let script = crate::guard::plain(&path).display().to_string();
    let time = seconds(args, 300, 1_800)?;
    let most = limit(args, 25)?;
    let folder = tempfile::tempdir().map_err(|error| failed(error.to_string()))?;
    let result = folder.path().join("result.cpuprofile");
    let result_name = result.display().to_string();
    let python = super::extension(&path) == "py";
    let mut command = if python {
        words(&["-m", "cProfile", "-o", &result_name])
    } else {
        words(&[
            "--cpu-prof",
            "--cpu-prof-name=result.cpuprofile",
            &format!("--cpu-prof-dir={}", folder.path().display()),
        ])
    };
    command.push(script);
    command.extend(strings(args, "arguments"));
    let program = if python { "python" } else { "node" };
    let ran = capture(context, program, &command, time).await?;
    let rows = if python {
        let reader = "import pstats,sys\ns=pstats.Stats(sys.argv[1]).stats\nr=sorted(((v[2],v[3],v[0],k) for k,v in s.items()),reverse=True)\nprint(sum(x[0] for x in r))\nfor own,total,calls,(f,l,n) in r[:500]: print(f'{own:.6f}\\t{total:.6f}\\t{calls}\\t{n}\\t{f}\\t{l}')";
        let table = capture(
            context,
            program,
            &words(&["-c", reader, &result_name]),
            QUICK,
        )
        .await?;
        if table.code != Some(0) {
            return Err(failed(format!(
                "the script left no profile, exit code {}\n{}",
                ran.code.unwrap_or(-1),
                last_lines(ran.text.trim(), 40)
            )));
        }
        python_rows(context.root, &table.text)
    } else {
        let saved = std::fs::read(&result).map_err(|_| {
            failed(format!(
                "the script left no profile, exit code {}\n{}",
                ran.code.unwrap_or(-1),
                last_lines(ran.text.trim(), 40)
            ))
        })?;
        let saved: Value =
            serde_json::from_slice(&saved).map_err(|error| failed(error.to_string()))?;
        node_rows(&saved)
    };
    Ok(format!(
        "Exit code {}\n{}\n\nLast output of the script:\n{}",
        ran.code.unwrap_or(-1),
        report("functions, slowest first by their own time", &rows, most),
        last_lines(ran.text.trim(), 10)
    ))
}

fn python_rows(root: &Path, table: &str) -> Vec<String> {
    let mut lines = table.lines();
    let all: f64 = lines
        .next()
        .and_then(|line| line.trim().parse().ok())
        .unwrap_or(0.0);
    let root = crate::guard::plain(root).display().to_string();
    lines
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            let [own, total, calls, name, file, number] = parts[..] else {
                return None;
            };
            let own: f64 = own.parse().ok()?;
            let total: f64 = total.parse().ok()?;
            let file = file.strip_prefix(&root).unwrap_or(file).trim_start_matches(['/', '\\']);
            Some(format!(
                "{:.1}%, {:.1} ms own, {:.1} ms with callees, {calls} calls: {name} {file}:{number}",
                own * 100.0 / all.max(1e-9),
                own * 1e3,
                total * 1e3
            ))
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn file_name(address: &str) -> String {
    reqwest::Url::parse(address)
        .ok()
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .map_or_else(
            || address.trim_start_matches("file:///").to_owned(),
            |path| path.display().to_string(),
        )
}

fn node_rows(profile: &Value) -> Vec<String> {
    let mut names: HashMap<u64, String> = HashMap::new();
    for node in profile["nodes"].as_array().into_iter().flatten() {
        let frame = &node["callFrame"];
        let file = frame["url"].as_str().unwrap_or_default();
        let name = frame["functionName"]
            .as_str()
            .filter(|name| !name.is_empty());
        names.insert(
            node["id"].as_u64().unwrap_or_default(),
            format!(
                "{} {}{}",
                name.unwrap_or("(anonymous)"),
                file_name(file),
                frame["lineNumber"]
                    .as_u64()
                    .filter(|_| !file.is_empty())
                    .map_or_else(String::new, |line| format!(":{}", line + 1))
            )
            .trim()
            .to_owned(),
        );
    }
    let mut own: BTreeMap<&str, i64> = BTreeMap::new();
    let mut all = 0;
    let steps = profile["timeDeltas"].as_array().into_iter().flatten();
    for (sample, step) in profile["samples"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(steps)
    {
        let step = step.as_i64().unwrap_or_default().max(0);
        let name = sample
            .as_u64()
            .and_then(|id| names.get(&id))
            .map_or("?", String::as_str);
        if name != "(idle)" {
            all += step;
            *own.entry(name).or_default() += step;
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let share = |time: i64| (time as f64 * 100.0 / all.max(1) as f64, time as f64 / 1e3);
    let mut rows: Vec<(i64, &str)> = own.into_iter().map(|(name, time)| (time, name)).collect();
    rows.sort_by(|a, b| b.cmp(a));
    rows.into_iter()
        .map(|(time, name)| {
            let (percent, spent) = share(time);
            format!("{percent:.1}%, {spent:.1} ms own: {name}")
        })
        .collect()
}

async fn memory(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut wanted = args.clone();
    if wanted["samples"].is_null() {
        wanted["samples"] = 20.into();
    }
    let found = crate::quality::process_info(context, &wanted, true).await?;
    let found: Value = serde_json::from_str(&found).map_err(|error| failed(error.to_string()))?;
    let points: Vec<(f64, f64)> = found["samples"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some((
                row["elapsed_ms"].as_f64()? / 1e3,
                row["private_bytes"].as_f64()?,
            ))
        })
        .collect();
    if points.len() < 3 {
        return Err(failed(
            "the process ended before enough measurements were taken",
        ));
    }
    Ok(trend(&points))
}

#[allow(clippy::cast_precision_loss)]
fn trend(points: &[(f64, f64)]) -> String {
    let all = points.len() as f64;
    let middle_x = points.iter().map(|(x, _)| x).sum::<f64>() / all;
    let middle_y = points.iter().map(|(_, y)| y).sum::<f64>() / all;
    let spread_x: f64 = points.iter().map(|(x, _)| (x - middle_x).powi(2)).sum();
    let spread_y: f64 = points.iter().map(|(_, y)| (y - middle_y).powi(2)).sum();
    let both: f64 = points
        .iter()
        .map(|(x, y)| (x - middle_x) * (y - middle_y))
        .sum();
    let slope = if spread_x > 0.0 { both / spread_x } else { 0.0 };
    let fit = if spread_x > 0.0 && spread_y > 0.0 {
        both * both / (spread_x * spread_y)
    } else {
        0.0
    };
    let mib = 1024.0 * 1024.0;
    let (first, last) = (points[0].1, points[points.len() - 1].1);
    let gain = (last - first) / first.max(1.0);
    let verdict = if slope > 0.0 && fit > 0.8 && gain > 0.05 {
        "It grew steadily the whole time. That is how a leak looks; watch it longer to be sure, because a cache that is still filling looks the same."
    } else if gain > 0.05 {
        "It grew, but in steps rather than steadily. Watch it longer while repeating the same action."
    } else {
        "It did not grow in this time."
    };
    let mut text = format!(
        "Private memory: {:.1} MiB at the start, {:.1} MiB at the end, highest {:.1} MiB\nChange: {:+.2} MiB per minute, steadiness {:.2} of 1\n{verdict}\n",
        first / mib,
        last / mib,
        points.iter().map(|(_, y)| *y).fold(0.0, f64::max) / mib,
        slope * 60.0 / mib,
        fit
    );
    for (time, bytes) in points {
        let _ = write!(text, "\n{time:.0} s: {:.1} MiB", bytes / mib);
    }
    text
}

fn port(args: &Value) -> Result<u16, ToolError> {
    u16::try_from(count(args, "port", 0)?)
        .ok()
        .filter(|port| *port > 0)
        .ok_or_else(|| invalid("port must be between 1 and 65535"))
}

fn listening(table: &str, port: u16) -> Vec<u32> {
    let mut found: Vec<u32> = table
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            let local = parts.get(1)?;
            let remote = parts.get(2)?;
            let same = local.rsplit_once(':')?.1.parse() == Ok(port);
            let listens = parts[0] == "TCP" && matches!(*remote, "0.0.0.0:0" | "[::]:0");
            (same && listens).then(|| parts.last()?.parse().ok())?
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

async fn listeners(context: &ToolContext<'_>, port: u16) -> Result<Vec<(u32, String)>, ToolError> {
    let mut found = Vec::new();
    if cfg!(windows) {
        let table = text(context, "netstat", &words(&["-ano"]), QUICK).await?;
        for pid in listening(&table, port) {
            let filter = format!("PID eq {pid}");
            let row = text(
                context,
                "tasklist",
                &words(&["/FI", &filter, "/FO", "CSV", "/NH"]),
                QUICK,
            )
            .await?;
            let name = row
                .trim()
                .strip_prefix('"')
                .and_then(|rest| rest.split('"').next());
            found.push((pid, name.unwrap_or("unknown").to_owned()));
        }
        return Ok(found);
    }
    let query = format!("-iTCP:{port}");
    let table = capture(
        context,
        "lsof",
        &words(&["-nP", &query, "-sTCP:LISTEN", "-Fpc"]),
        QUICK,
    )
    .await?;
    let mut pid = None;
    for line in table.text.lines() {
        if let Some(number) = line.strip_prefix('p') {
            pid = number.parse().ok();
        } else if let (Some(name), Some(pid)) = (line.strip_prefix('c'), pid) {
            found.push((pid, name.to_owned()));
        }
    }
    Ok(found)
}

async fn stop_port(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let port = port(args)?;
    let found = listeners(context, port).await?;
    if found.is_empty() {
        return Ok(format!("Nothing listens on port {port}."));
    }
    let wanted = optional_string(args, "program")?;
    let mut rows = Vec::new();
    for (pid, name) in found {
        let other = wanted.as_ref().is_some_and(|wanted| {
            !name.eq_ignore_ascii_case(wanted)
                && !name.eq_ignore_ascii_case(&format!("{wanted}.exe"))
        });
        if other {
            return Err(invalid(format!(
                "port {port} belongs to {name}; nothing was ended"
            )));
        }
        if pid <= 4 || pid == std::process::id() {
            return Err(ToolError::new(
                bh_types::ErrorCode::PolicyDenied,
                format!("port {port} belongs to {name}, which Barry does not end"),
            ));
        }
        let number = pid.to_string();
        let (program, command) = if cfg!(windows) {
            ("taskkill", words(&["/PID", &number, "/T", "/F"]))
        } else {
            ("kill", words(&["--", &number]))
        };
        text(context, program, &command, QUICK).await?;
        rows.push(format!("Ended {name}, process {pid}"));
    }
    Ok(rows.join("\n"))
}

async fn file_diff(context: &ToolContext<'_>, args: &Value, staged: bool) -> Outcome {
    let path = crate::git::pathspec(context, &string_arg(args, "path")?)?;
    let mut command = words(&["diff", "--no-color", "--no-ext-diff", "--no-textconv"]);
    if staged {
        command.push("--cached".to_owned());
    }
    command.extend(["--".to_owned(), path]);
    let diff = crate::git::capture(context, &command, 0).await?;
    if diff.matches("\ndiff --git ").count() > 0 {
        return Err(invalid("path must be one file"));
    }
    Ok(diff)
}

fn split_hunks(diff: &str) -> (String, Vec<String>) {
    let mut head = String::new();
    let mut hunks: Vec<String> = Vec::new();
    for line in diff.split_inclusive('\n') {
        if line.starts_with("@@ ") {
            hunks.push(line.to_owned());
        } else if let Some(hunk) = hunks.last_mut() {
            hunk.push_str(line);
        } else {
            head.push_str(line);
        }
    }
    (head, hunks)
}

fn numbered(hunks: &[String]) -> String {
    if hunks.is_empty() {
        return "The file has no such changes. A new file must be added as a whole.".to_owned();
    }
    hunks
        .iter()
        .enumerate()
        .map(|(index, hunk)| format!("change {}\n{}", index + 1, hunk.trim_end()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

async fn stage(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let unstage = flag_arg(args, "unstage");
    let diff = file_diff(context, args, unstage).await?;
    let (head, hunks) = split_hunks(&diff);
    let mut chosen: Vec<usize> = super::numbers(args, "numbers")?
        .into_iter()
        .map(|number| {
            (1..=hunks.len())
                .find(|index| {
                    u32::try_from(*index)
                        .is_ok_and(|index| f64::from(index).total_cmp(&number).is_eq())
                })
                .ok_or_else(|| {
                    invalid(format!(
                        "there is no change {number}; the file has {}",
                        hunks.len()
                    ))
                })
        })
        .collect::<Result<_, _>>()?;
    chosen.sort_unstable();
    chosen.dedup();
    let patch: String = std::iter::once(head)
        .chain(chosen.iter().map(|index| hunks[index - 1].clone()))
        .collect();
    let mut file = tempfile::NamedTempFile::new().map_err(|error| failed(error.to_string()))?;
    std::io::Write::write_all(&mut file, patch.as_bytes())
        .map_err(|error| failed(error.to_string()))?;
    let place = file.path().display().to_string();
    let mut command = words(&["apply", "--cached", "--recount", "--whitespace=nowarn"]);
    if unstage {
        command.push("--reverse".to_owned());
    }
    command.push(place);
    crate::git::capture(context, &command, 0).await?;
    Ok(format!(
        "{} {} of {} changes",
        if unstage { "Unstaged" } else { "Staged" },
        chosen.len(),
        hunks.len()
    ))
}

async fn delete_branches(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let mut rows = Vec::new();
    for name in strings(args, "names").into_iter().take(100) {
        let name = safe_range(&name, "branch")?;
        rows.push(match git(context, &["branch", "-d", "--", &name]).await {
            Ok(text) => text.trim().to_owned(),
            Err(error) => format!("{name} was kept: {}", clip(&error.message)),
        });
    }
    if rows.is_empty() {
        return Err(invalid("name at least one branch"));
    }
    Ok(rows.join("\n"))
}

const THREADS: &str = "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){title reviewThreads(first:100){nodes{id isResolved isOutdated path line comments(first:50){nodes{author{login} body createdAt}}}}}}}";
const REPLY: &str = "mutation($thread:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$thread,body:$body}){comment{url}}}";

async fn gh(context: &ToolContext<'_>, command: &[String]) -> Outcome {
    if !crate::which("gh") {
        return Err(failed(
            "the GitHub program gh is not installed or not in PATH",
        ));
    }
    text(context, "gh", command, 180).await
}

fn threads_text(found: &Value, all: bool) -> String {
    let request = &found["data"]["repository"]["pullRequest"];
    let nodes = request["reviewThreads"]["nodes"].as_array();
    let rows: Vec<String> = nodes
        .into_iter()
        .flatten()
        .filter(|thread| all || thread["isResolved"] != true)
        .map(|thread| {
            let mut row = format!(
                "\n{}{} [{}{}] {}",
                thread["path"].as_str().unwrap_or("?"),
                thread["line"]
                    .as_u64()
                    .map_or_else(String::new, |line| format!(":{line}")),
                if thread["isResolved"] == true {
                    "resolved"
                } else {
                    "open"
                },
                if thread["isOutdated"] == true {
                    ", outdated"
                } else {
                    ""
                },
                thread["id"].as_str().unwrap_or("?")
            );
            for note in thread["comments"]["nodes"].as_array().into_iter().flatten() {
                let body: String = note["body"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(2_000)
                    .collect();
                let _ = write!(
                    row,
                    "\n  {}: {}",
                    note["author"]["login"].as_str().unwrap_or("unknown"),
                    body.trim().replace('\n', "\n  ")
                );
            }
            row
        })
        .collect();
    report("review threads", &rows, 100)
}

async fn threads(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let number = count(args, "number", 0)?;
    let command = words(&[
        "api",
        "graphql",
        "-F",
        "owner={owner}",
        "-F",
        "name={repo}",
        "-F",
        &format!("number={number}"),
        "-f",
        &format!("query={THREADS}"),
    ]);
    let found: Value = serde_json::from_str(&gh(context, &command).await?)
        .map_err(|error| failed(format!("GitHub sent an unreadable answer: {error}")))?;
    Ok(threads_text(&found, flag_arg(args, "all")))
}

async fn reply(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let thread = launch::plain_name(&string_arg(args, "thread")?, "thread id")?;
    let body = string_arg(args, "body")?;
    if body.trim().is_empty() {
        return Err(invalid("body cannot be blank"));
    }
    let command = words(&[
        "api",
        "graphql",
        "-f",
        &format!("thread={thread}"),
        "-f",
        &format!("body={body}"),
        "-f",
        &format!("query={REPLY}"),
        "--jq",
        ".data.addPullRequestReviewThreadReply.comment.url",
    ]);
    Ok(format!("Answered: {}", gh(context, &command).await?.trim()))
}

fn failure_lines(log: &str, most: usize) -> String {
    let stamp = fixed(r"^\u{feff}?\d{4}-\d\d-\d\dT[\d:.]+Z ?");
    let wrong = fixed(
        r"(?i)##\[error\]|\berror\b|\bfailed\b|\bfailure\b|panicked|exception|traceback|assert",
    );
    let lines: Vec<(String, String)> = log
        .lines()
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (job, step, rest) = (parts.next(), parts.next(), parts.next());
            match (job, step, rest) {
                (Some(job), Some(step), Some(rest)) => (
                    format!("{job}, {step}"),
                    crate::plain_terminal_text(&stamp.replace(rest, "")).into_owned(),
                ),
                _ => (String::new(), crate::plain_terminal_text(line).into_owned()),
            }
        })
        .collect();
    let mut keep = vec![false; lines.len()];
    for (index, (_, line)) in lines.iter().enumerate() {
        if wrong.is_match(line) {
            let end = (index + 6).min(lines.len());
            keep[index.saturating_sub(4)..end].fill(true);
        }
    }
    if !keep.contains(&true) {
        let start = lines.len().saturating_sub(most);
        keep[start..].fill(true);
    }
    let mut text = String::new();
    let mut place = "";
    let mut shown = 0;
    let mut gap = false;
    for ((head, line), keep) in lines.iter().zip(&keep) {
        if !keep {
            gap = true;
            continue;
        }
        if shown == most {
            text.push_str("\n… more lines were left out; raise limit to see them");
            break;
        }
        if head != place {
            place = head;
            let _ = write!(text, "\n\n[{head}]");
        } else if gap {
            text.push_str("\n…");
        }
        gap = false;
        shown += 1;
        let _ = write!(text, "\n{line}");
    }
    text.trim().to_owned()
}

async fn explain(context: &ToolContext<'_>, args: &Value) -> Outcome {
    let run = if let Some(run) = args["run"].as_u64() {
        run.to_string()
    } else {
        let mut command = words(&[
            "run",
            "list",
            "--status",
            "failure",
            "--limit",
            "1",
            "--json",
            "databaseId",
            "--jq",
            ".[0].databaseId",
        ]);
        if let Some(branch) = optional_string(args, "branch")? {
            command.extend([
                "--branch".to_owned(),
                launch::plain_name(&branch, "branch")?,
            ]);
        }
        let found = gh(context, &command).await?;
        let found = found.trim();
        if found.is_empty() || found == "null" {
            return Ok("No failed run was found.".to_owned());
        }
        found.to_owned()
    };
    let about = gh(
        context,
        &words(&[
            "run",
            "view",
            &run,
            "--json",
            "displayTitle,workflowName,headBranch,headSha,url,conclusion,jobs",
        ]),
    )
    .await?;
    let about: Value = serde_json::from_str(&about).map_err(|error| failed(error.to_string()))?;
    let mut text = format!(
        "{}: {}\nbranch {}, commit {}, {}\n{}",
        about["workflowName"].as_str().unwrap_or("?"),
        about["displayTitle"].as_str().unwrap_or("?"),
        about["headBranch"].as_str().unwrap_or("?"),
        about["headSha"]
            .as_str()
            .unwrap_or("?")
            .chars()
            .take(10)
            .collect::<String>(),
        about["conclusion"].as_str().unwrap_or("still running"),
        about["url"].as_str().unwrap_or_default()
    );
    for job in about["jobs"].as_array().into_iter().flatten() {
        if job["conclusion"] != "failure" {
            continue;
        }
        let steps: Vec<&str> = job["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|step| step["conclusion"] == "failure")
            .filter_map(|step| step["name"].as_str())
            .collect();
        let _ = write!(
            text,
            "\nfailed: {}, step {}",
            job["name"].as_str().unwrap_or("?"),
            steps.join(", ")
        );
    }
    let log = gh(context, &words(&["run", "view", &run, "--log-failed"])).await?;
    let _ = write!(text, "\n\n{}", failure_lines(&log, limit(args, 120)?));
    Ok(text)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use serde_json::json;

    use super::{failure_lines, listening, node_rows, split_hunks, threads_text, trend};

    #[test]
    fn only_real_listeners_of_a_port_are_found() {
        let table = "  TCP    0.0.0.0:3000     0.0.0.0:0    ABHÖREN   12\r\n  TCP    [::]:3000   [::]:0  LISTENING  12\r\n  TCP    127.0.0.1:3000   127.0.0.1:5000  ESTABLISHED  9\r\n  TCP    0.0.0.0:13000   0.0.0.0:0  LISTENING  7\r\n  UDP    0.0.0.0:3000   *:*   8\r\n";
        assert_eq!(listening(table, 3000), [12]);
    }

    #[test]
    fn steady_growth_is_told_apart_from_noise() {
        let points = |step: f64| -> Vec<(f64, f64)> {
            (0..20u32)
                .map(|n| (f64::from(n), 1e8 + f64::from(n) * step))
                .collect()
        };
        assert!(trend(&points(2e6)).contains("a leak looks"));
        assert!(trend(&points(0.0)).contains("did not grow"));
    }

    #[test]
    fn a_patch_is_split_into_its_changes() {
        let diff =
            "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n@@ -9 +9 @@\n-c\n+d\n";
        let (head, hunks) = split_hunks(diff);
        assert!(head.ends_with("+++ b/x\n"));
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[1], "@@ -9 +9 @@\n-c\n+d\n");
    }

    #[test]
    fn node_profiles_add_up_the_time_of_each_function() {
        let rows = node_rows(&json!({"nodes":[
            {"id":1,"callFrame":{"functionName":"slow","url":"file:///a.js","lineNumber":4}},
            {"id":2,"callFrame":{"functionName":"(idle)","url":"","lineNumber":-1}}],
            "samples":[1,2,1],"timeDeltas":[1000,9000,3000]}));
        assert_eq!(rows, ["100.0%, 4.0 ms own: slow a.js:5"]);
    }

    #[test]
    fn a_failed_log_is_cut_to_the_lines_around_errors() {
        let mut log = String::new();
        for n in 0..50 {
            let _ = writeln!(log, "test\tRun\t2026-01-01T00:00:00.1Z line {n}");
        }
        log.push_str("test\tRun\t2026-01-01T00:00:00.1Z ##[error]it broke\n");
        let text = failure_lines(&log, 100);
        assert_eq!(
            text,
            "[test, Run]\nline 46\nline 47\nline 48\nline 49\n##[error]it broke"
        );
    }

    #[test]
    fn open_threads_are_listed_with_their_ids() {
        let found = json!({"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[
            {"id":"T1","isResolved":false,"path":"a.rs","line":4,"comments":{"nodes":[{"author":{"login":"ann"},"body":"Why?\nSay it."}]}},
            {"id":"T2","isResolved":true,"path":"b.rs","comments":{"nodes":[]}}]}}}}});
        let text = threads_text(&found, false);
        assert!(
            text.contains("a.rs:4 [open] T1\n  ann: Why?\n  Say it."),
            "{text}"
        );
        assert!(!text.contains("T2"));
    }
}
