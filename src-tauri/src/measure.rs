use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use bh_types::{
    Usage,
    ipc::{CloseReason, StreamFrame, UiEvent},
};
use serde::{Deserialize, Serialize};

use crate::{automations::now_secs, commands::AppState, headless, turn::FrameSink};

const TASKS: &str = include_str!("../measure/tasks.toml");
const FILE_TOOLS: [&str; 3] = ["write_file", "edit_file", "multi_edit"];

pub struct Options {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tasks: Vec<String>,
    pub repeat: usize,
    pub json: bool,
}

#[derive(Deserialize)]
struct TaskSet {
    task: Vec<Task>,
}

#[derive(Deserialize)]
struct Task {
    name: String,
    prompt: String,
    files: BTreeMap<String, String>,
    #[serde(default)]
    answer: Vec<String>,
    #[serde(default)]
    checks: Vec<Check>,
    #[cfg(test)]
    #[serde(default)]
    solution: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    file: String,
    equals: Option<String>,
    json: Option<String>,
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    lacks: Vec<String>,
    #[serde(default)]
    any: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Tried {
    task: String,
    passed: bool,
    reason: Option<String>,
    seconds: u64,
    tools: u64,
    tokens: u64,
    cost_micros: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Report {
    at: u64,
    version: String,
    model: String,
    tries: Vec<Tried>,
}

#[derive(Default)]
struct Meter {
    usages: Mutex<Vec<Usage>>,
    tools: AtomicU64,
}

impl FrameSink for Meter {
    fn send(&self, frame: StreamFrame) -> Result<(), String> {
        match frame {
            StreamFrame::Usage(request) => {
                self.usages
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend(request.usage);
            }
            StreamFrame::Batch { events } => {
                let started = events
                    .iter()
                    .filter(|event| matches!(event, UiEvent::ToolCall { .. }))
                    .count();
                self.tools.fetch_add(started as u64, Ordering::AcqRel);
            }
            _ => {}
        }
        Ok(())
    }
}

fn tasks() -> Result<Vec<Task>, String> {
    toml::from_str::<TaskSet>(TASKS)
        .map(|set| set.task)
        .map_err(|error| error.to_string())
}

fn lay_out(root: &Path, files: &BTreeMap<String, String>) -> std::io::Result<()> {
    for (name, text) in files {
        let path = root.join(name);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(path, text)?;
    }
    Ok(())
}

fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(start, found)| {
        let joined = |edge: Option<char>| edge.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !joined(text[..start].chars().next_back())
            && !joined(text[start + found.len()..].chars().next())
    })
}

fn failure(task: &Task, root: &Path, answer: &str) -> Option<String> {
    let lowered = answer.to_lowercase();
    if let Some(word) = task
        .answer
        .iter()
        .find(|word| !has_word(&lowered, &word.to_lowercase()))
    {
        return Some(format!("the answer does not say {word}"));
    }
    task.checks.iter().find_map(|check| wrong(check, root))
}

fn wrong(check: &Check, root: &Path) -> Option<String> {
    let name = &check.file;
    let Ok(text) = std::fs::read_to_string(root.join(name)) else {
        return Some(format!("{name} is missing"));
    };
    let text = text.replace("\r\n", "\n");
    if check
        .equals
        .as_ref()
        .is_some_and(|expected| expected.trim_end() != text.trim_end())
    {
        return Some(format!("{name} is not what was asked for"));
    }
    if let Some(expected) = &check.json {
        let read = |text: &str| serde_json::from_str::<serde_json::Value>(text).ok();
        if read(&text).is_none() || read(&text) != read(expected) {
            return Some(format!("{name} does not hold the expected values"));
        }
    }
    if check.contains.iter().any(|part| !text.contains(part)) {
        return Some(format!("{name} lacks something it needs"));
    }
    if check.lacks.iter().any(|part| text.contains(part)) {
        return Some(format!("{name} still has something that had to go"));
    }
    if !check.any.is_empty() && !check.any.iter().any(|part| text.contains(part)) {
        return Some(format!("{name} does not have the change"));
    }
    None
}

async fn attempt(state: &AppState, task: &Task, options: &Options) -> Result<Tried, String> {
    let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
    lay_out(folder.path(), &task.files).map_err(|error| error.to_string())?;
    let meter = Arc::new(Meter::default());
    let started = Instant::now();
    let outcome = headless::run_once(
        state,
        headless::Options {
            prompt: task.prompt.clone(),
            project: Some(folder.path().to_owned()),
            provider: options.provider.clone(),
            model: options.model.clone(),
            allowed_tools: FILE_TOOLS.map(str::to_owned).to_vec(),
        },
        Arc::<Meter>::clone(&meter),
    )
    .await?;
    let reason = match outcome.close {
        CloseReason::Completed { .. } => failure(task, folder.path(), &outcome.text),
        CloseReason::Cancelled => Some("the run took too long".to_owned()),
        CloseReason::Failed { error } => Some(error.message),
    };
    let usages = meter.usages.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(Tried {
        task: task.name.clone(),
        passed: reason.is_none(),
        reason,
        seconds: started.elapsed().as_secs(),
        tools: meter.tools.load(Ordering::Acquire),
        tokens: usages
            .iter()
            .map(|usage| usage.total_input().saturating_add(usage.output_tokens))
            .sum(),
        cost_micros: usages
            .iter()
            .map(|usage| {
                bh_types::request_cost(outcome.price, *usage, crate::automations::now_secs())
            })
            .sum(),
    })
}

fn passed(report: &Report) -> usize {
    report.tries.iter().filter(|tried| tried.passed).count()
}

fn cost(report: &Report) -> Option<u64> {
    report.tries.iter().map(|tried| tried.cost_micros).sum()
}

fn describe(report: &Report, previous: Option<&Report>) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    let seconds: u64 = report.tries.iter().map(|tried| tried.seconds).sum();
    let tokens: u64 = report.tries.iter().map(|tried| tried.tokens).sum();
    let _ = write!(
        text,
        "{}: {} of {} passed, {seconds} s, {tokens} tokens",
        report.model,
        passed(report),
        report.tries.len()
    );
    if let Some(cost) = cost(report) {
        let _ = write!(text, ", estimated cost {}", bh_types::dollars(cost));
    }
    let Some(previous) = previous else {
        return text;
    };
    let _ = write!(
        text,
        "\nLast time with this model (Barry {}): {} of {} passed",
        previous.version,
        passed(previous),
        previous.tries.len()
    );
    let rate = |report: &Report, name: &str| {
        let tries: Vec<_> = report.tries.iter().filter(|t| t.task == name).collect();
        (!tries.is_empty()).then(|| (tries.iter().filter(|t| t.passed).count(), tries.len()))
    };
    let mut names: Vec<&str> = report.tries.iter().map(|t| t.task.as_str()).collect();
    names.dedup();
    for name in names {
        let (Some((now, all)), Some((before, count))) = (rate(report, name), rate(previous, name))
        else {
            continue;
        };
        match (now * count).cmp(&(before * all)) {
            std::cmp::Ordering::Less => {
                let _ = write!(text, "\n  worse: {name}");
            }
            std::cmp::Ordering::Greater => {
                let _ = write!(text, "\n  better: {name}");
            }
            std::cmp::Ordering::Equal => {}
        }
    }
    text
}

fn folder() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join("BarryHarness")
        .join("measurements")
}

fn last_report(folder: &Path, model: &str) -> Option<Report> {
    std::fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| std::fs::read(entry.ok()?.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<Report>(&bytes).ok())
        .filter(|report| report.model == model)
        .max_by_key(|report| report.at)
}

fn save(folder: &Path, report: &Report) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = folder.join(format!("{}.json", report.at));
    std::fs::write(&path, serde_json::to_vec_pretty(report)?)?;
    Ok(path)
}

pub async fn run(state: &AppState, options: Options) -> Result<(), String> {
    let mut chosen = tasks()?;
    if let Some(unknown) = options
        .tasks
        .iter()
        .find(|name| !chosen.iter().any(|task| task.name == **name))
    {
        let known: Vec<&str> = chosen.iter().map(|task| task.name.as_str()).collect();
        return Err(format!(
            "There is no task named {unknown}. Choose from: {}",
            known.join(", ")
        ));
    }
    if !options.tasks.is_empty() {
        chosen.retain(|task| options.tasks.contains(&task.name));
    }
    let settings = state.readable_settings().map_err(|error| error.message)?;
    let mut report = Report {
        at: now_secs(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        model: format!(
            "{}/{}",
            options.provider.as_ref().unwrap_or(&settings.provider),
            options.model.as_ref().unwrap_or(&settings.model)
        ),
        tries: Vec::new(),
    };
    for task in &chosen {
        for _ in 0..options.repeat {
            let tried = attempt(state, task, &options).await?;
            let mark = if tried.passed { "passed" } else { "failed" };
            let why = tried
                .reason
                .as_ref()
                .map_or_else(String::new, |reason| format!(": {reason}"));
            eprintln!(
                "{mark}  {}  {} s, {} tool calls, {} tokens{why}",
                tried.task, tried.seconds, tried.tools, tried.tokens
            );
            report.tries.push(tried);
        }
    }
    let folder = folder();
    let previous = last_report(&folder, &report.model);
    let path = save(&folder, &report).map_err(|error| error.to_string())?;
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
        );
    } else {
        println!("{}", describe(&report, previous.as_ref()));
        println!("Saved in {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Report, Tried, describe, failure, has_word, last_report, lay_out, save, tasks};

    #[test]
    fn every_task_fails_untouched_and_passes_when_solved() {
        let all = tasks().unwrap();
        assert!(all.len() >= 12);
        for task in &all {
            let folder = tempfile::tempdir().unwrap();
            lay_out(folder.path(), &task.files).unwrap();
            let name = &task.name;
            assert!(failure(task, folder.path(), "").is_some(), "{name}");
            lay_out(folder.path(), &task.solution).unwrap();
            let answer = format!("It is **{}**.", task.answer.join(" "));
            assert_eq!(failure(task, folder.path(), &answer), None, "{name}");
        }
        let mut names: Vec<_> = all.iter().map(|task| &task.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), all.len());
    }

    #[test]
    fn an_answer_must_hold_the_whole_word() {
        assert!(has_word("there are 3 users", "3"));
        assert!(!has_word("there are 13 users", "3"));
        assert!(!has_word("retry_checkout_now", "retry_checkout"));
    }

    #[test]
    fn a_report_is_compared_with_the_last_one_of_the_same_model() {
        let folder = tempfile::tempdir().unwrap();
        let tried = |task: &str, passed| Tried {
            task: task.to_owned(),
            passed,
            cost_micros: Some(20_000),
            ..Tried::default()
        };
        let report = |at, model: &str, tries| Report {
            at,
            version: "1.0.0".to_owned(),
            model: model.to_owned(),
            tries,
        };
        let old = report(1, "a/m", vec![tried("one", true), tried("two", false)]);
        save(folder.path(), &old).unwrap();
        save(folder.path(), &report(2, "b/m", Vec::new())).unwrap();
        assert_eq!(last_report(folder.path(), "a/m"), Some(old.clone()));
        let new = report(3, "a/m", vec![tried("one", false), tried("two", true)]);
        let text = describe(&new, Some(&old));
        assert!(text.contains("1 of 2 passed"), "{text}");
        assert!(text.contains("worse: one"), "{text}");
        assert!(text.contains("better: two"), "{text}");
        assert!(text.contains("$0.04"), "{text}");
    }
}
