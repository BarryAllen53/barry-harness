use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use bh_types::ErrorCode;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    ToolContext,
    guard::{ToolError, resolve},
    optional_string, relative, string_arg,
};

mod dap;
mod node;

const REQUEST_LIMIT: Duration = Duration::from_secs(30);
const DEFAULT_WAIT_MS: u64 = 15_000;
const MAX_WAIT_MS: u64 = 300_000;
const SETTLE_LIMIT: Duration = Duration::from_secs(3);
const SETTLE_PAUSE: Duration = Duration::from_millis(50);
const MAX_LOG: usize = 16 * 1024;
const MAX_VARIABLES: usize = 60;
const VALUE_CHARS: usize = 300;
const ENTRY_STOPS: usize = 3;
const SOURCE_AROUND: u64 = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Continue,
    Over,
    Into,
    Out,
    Pause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Running,
    Stopped(String),
    Ended(Option<i64>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Point {
    line: u64,
    condition: Option<String>,
}

type Points = BTreeMap<PathBuf, Vec<Point>>;

struct Launch {
    root: PathBuf,
    program: PathBuf,
    args: Vec<String>,
    options: Value,
    points: Points,
}

struct Frame {
    name: String,
    file: Option<PathBuf>,
    line: u64,
    id: Value,
}

struct Variable {
    name: String,
    value: String,
    handle: Value,
}

trait Engine: Send {
    fn set_breakpoints(&mut self, file: &Path, points: &[Point]) -> Result<Vec<String>, ToolError>;
    fn resume(&mut self, step: Step) -> Result<(), ToolError>;
    fn wait(&mut self, limit: Duration, cancel: &CancellationToken) -> State;
    fn frames(&mut self) -> Result<Vec<Frame>, ToolError>;
    fn scopes(&mut self, frame: &Frame) -> Result<Vec<Variable>, ToolError>;
    fn children(&mut self, handle: &Value) -> Result<Vec<Variable>, ToolError>;
    fn evaluate(&mut self, frame: &Frame, expression: &str) -> Result<String, ToolError>;
    fn close(&mut self);
    fn entry_grace(&self) -> Duration {
        Duration::ZERO
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<String>>);

impl Log {
    fn push(&self, text: &str) {
        let mut log = lock(&self.0);
        log.push_str(text);
        if log.len() > MAX_LOG {
            let mut cut = log.len() - MAX_LOG;
            while !log.is_char_boundary(cut) {
                cut += 1;
            }
            log.drain(..cut);
        }
    }

    fn take(&self) -> String {
        std::mem::take(&mut lock(&self.0))
    }
}

struct Session {
    engine: Box<dyn Engine>,
    points: Points,
    log: Log,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.engine.close();
    }
}

type Shared = Arc<Mutex<Session>>;

static SESSIONS: LazyLock<Mutex<HashMap<String, Shared>>> = LazyLock::new(Mutex::default);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolFailed, message)
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .map_or_else(|| path.to_path_buf(), PathBuf::from)
}

fn collect(mut stream: impl Read + Send + 'static, log: Log) {
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(count @ 1..) = stream.read(&mut buffer) {
            log.push(&String::from_utf8_lossy(&buffer[..count]));
        }
    });
}

fn kill(child: &mut Child) {
    if matches!(child.try_wait(), Ok(None)) {
        #[cfg(windows)]
        {
            let mut command = std::process::Command::new("taskkill");
            bh_process::quiet_std(&mut command);
            let _ = command
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = child.kill();
    }
    let _ = child.wait();
}

pub fn forget(scope: &str) {
    let removed = lock(&SESSIONS).remove(scope);
    drop(removed);
}

pub fn shutdown() {
    let all = std::mem::take(&mut *lock(&SESSIONS));
    drop(all);
}

fn session(scope: &str) -> Result<Shared, ToolError> {
    lock(&SESSIONS)
        .get(scope)
        .cloned()
        .ok_or_else(|| invalid("no program is being debugged. Start one with debugger_start."))
}

fn parse_point(root: &Path, text: &str) -> Result<(PathBuf, Point), ToolError> {
    let (place, condition) = text
        .split_once(" if ")
        .map_or((text, None), |(place, condition)| (place, Some(condition)));
    let (file, line) = place
        .trim()
        .rsplit_once(':')
        .and_then(|(file, line)| Some((file, line.parse::<u64>().ok()?)))
        .filter(|(_, line)| *line > 0)
        .ok_or_else(|| {
            invalid(format!(
                "{text:?} is not a breakpoint; write file:line or file:line if condition"
            ))
        })?;
    let file = resolve(root, file)?;
    if !file.is_file() {
        return Err(invalid(format!("{} does not exist", relative(root, &file))));
    }
    let condition = condition
        .map(|condition| condition.trim().to_owned())
        .filter(|condition| !condition.is_empty());
    Ok((file, Point { line, condition }))
}

fn parse_points(root: &Path, args: &Value, key: &str) -> Result<Points, ToolError> {
    let mut points = Points::new();
    for text in args[key].as_array().into_iter().flatten() {
        let (file, point) = parse_point(root, text.as_str().unwrap_or_default())?;
        points.entry(file).or_default().push(point);
    }
    Ok(points)
}

fn wait_of(args: &Value) -> Duration {
    let wait = args["wait_ms"].as_u64().unwrap_or(DEFAULT_WAIT_MS);
    Duration::from_millis(wait.min(MAX_WAIT_MS))
}

fn python(root: &Path) -> PathBuf {
    [".venv", "venv"]
        .iter()
        .flat_map(|folder| {
            ["Scripts/python.exe", "bin/python"].map(|file| root.join(folder).join(file))
        })
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(bh_process::resolve_program("python")))
}

fn adapter(root: &Path, program: &Path, args: &Value) -> Result<dap::Adapter, ToolError> {
    let named = |name: &str| PathBuf::from(bh_process::resolve_program(name));
    let own = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
    if let Some(command) = args["adapter"]
        .as_array()
        .filter(|command| !command.is_empty())
    {
        let mut command = command
            .iter()
            .filter_map(|part| part.as_str().map(str::to_owned));
        return Ok(dap::Adapter {
            program: named(&command.next().unwrap_or_default()),
            args: command.collect(),
            help: "Check the adapter command.",
            over_network: false,
            launch: json!({}),
        });
    }
    let kind = program
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    Ok(match kind.as_str() {
        "py" => dap::Adapter {
            program: python(root),
            args: own(&["-m", "debugpy.adapter"]),
            help: "Python needs debugpy: python -m pip install debugpy.",
            over_network: false,
            launch: json!({"type":"python","request":"launch","console":"internalConsole","justMyCode":true}),
        },
        "go" => dap::Adapter {
            program: named("dlv"),
            args: own(&["dap", "--listen=127.0.0.1:0"]),
            help: "Go needs Delve: go install github.com/go-delve/delve/cmd/dlv@latest.",
            over_network: true,
            launch: json!({"mode":"debug"}),
        },
        "dart" => dap::Adapter {
            program: named("dart"),
            args: own(&["debug_adapter"]),
            help: "Dart needs the Dart SDK on PATH.",
            over_network: false,
            launch: json!({}),
        },
        "" | "exe" => {
            let gdb = !crate::which("lldb-dap") && crate::which("gdb");
            dap::Adapter {
                program: named(if gdb { "gdb" } else { "lldb-dap" }),
                args: if gdb {
                    own(&["--interpreter=dap"])
                } else {
                    Vec::new()
                },
                help: "Compiled programs need lldb-dap from LLVM or gdb 14 or newer on PATH.",
                over_network: false,
                launch: json!({}),
            }
        }
        "rs" | "c" | "cpp" | "cc" | "zig" => {
            return Err(invalid(
                "build the program with debug information first and give the compiled file as program",
            ));
        }
        other => {
            return Err(invalid(format!(
                "there is no built-in debugger for .{other} files; give a debug adapter command in adapter"
            )));
        }
    })
}

fn advance(
    engine: &mut dyn Engine,
    context: &ToolContext<'_>,
    args: &Value,
) -> Result<State, ToolError> {
    let state = settled(engine, context, args);
    if !stopped_at(&state, "exit") {
        return Ok(state);
    }
    engine.resume(Step::Continue)?;
    Ok(engine.wait(wait_of(args), &context.cancel))
}

fn stopped_at(state: &State, place: &str) -> bool {
    matches!(state, State::Stopped(reason) if reason == place)
}

fn settled(engine: &mut dyn Engine, context: &ToolContext<'_>, args: &Value) -> State {
    let mut state = engine.wait(wait_of(args), &context.cancel);
    let limit = Instant::now() + SETTLE_LIMIT;
    while matches!(state, State::Stopped(_))
        && !stopped_at(&state, "exit")
        && engine.frames().is_err()
        && !context.cancel.is_cancelled()
        && Instant::now() < limit
    {
        std::thread::sleep(SETTLE_PAUSE);
        state = engine.wait(wait_of(args), &context.cancel);
    }
    state
}

fn leaves_entry(engine: &mut dyn Engine, context: &ToolContext<'_>) -> bool {
    let limit = Instant::now() + engine.entry_grace();
    while Instant::now() < limit && !context.cancel.is_cancelled() {
        std::thread::sleep(SETTLE_PAUSE);
        if !stopped_at(&engine.wait(Duration::ZERO, &context.cancel), "entry") {
            return true;
        }
    }
    false
}

pub fn start(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    if crate::sandbox::enabled() {
        return Err(failed(
            "the debugger cannot run inside the command sandbox. Ask the user to turn the sandbox off in Settings.",
        ));
    }
    let program = resolve(context.root, &string_arg(args, "program")?)?;
    if !program.is_file() {
        return Err(invalid(format!(
            "{} does not exist",
            relative(context.root, &program)
        )));
    }
    let points = parse_points(context.root, args, "breakpoints")?;
    let launch = Launch {
        root: context.root.to_path_buf(),
        program,
        args: args["args"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect(),
        options: args["options"].clone(),
        points,
    };
    forget(context.scope);
    let log = Log::default();
    let script = launch.program.extension().is_some_and(|kind| {
        ["js", "mjs", "cjs", "ts", "mts", "cts"]
            .iter()
            .any(|known| kind.eq_ignore_ascii_case(known))
    });
    let mut engine: Box<dyn Engine> = if script && args["adapter"].is_null() {
        Box::new(node::Node::start(&launch, log.clone())?)
    } else {
        let adapter = adapter(context.root, &launch.program, args)?;
        Box::new(dap::Dap::start(&adapter, &launch, log.clone())?)
    };
    let mut state = advance(engine.as_mut(), context, args)?;
    for _ in 0..ENTRY_STOPS {
        if launch.points.is_empty() || !stopped_at(&state, "entry") {
            break;
        }
        if !leaves_entry(engine.as_mut(), context) {
            engine.resume(Step::Continue)?;
        }
        state = advance(engine.as_mut(), context, args)?;
    }
    let mut session = Session {
        engine,
        points: launch.points,
        log,
    };
    let text = describe(&mut session, context.root, &state);
    if !matches!(state, State::Ended(_)) {
        lock(&SESSIONS).insert(context.scope.to_owned(), Arc::new(Mutex::new(session)));
    }
    text
}

pub fn step(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let shared = session(context.scope)?;
    let mut session = lock(&shared);
    let action = string_arg(args, "action")?;
    let step = match action.as_str() {
        "continue" => Some(Step::Continue),
        "over" => Some(Step::Over),
        "into" => Some(Step::Into),
        "out" => Some(Step::Out),
        "pause" => Some(Step::Pause),
        _ => None,
    };
    let now = session.engine.wait(Duration::ZERO, &context.cancel);
    let stopped = matches!(now, State::Stopped(_));
    match step {
        Some(Step::Pause) if stopped => {}
        Some(Step::Pause) => session.engine.resume(Step::Pause)?,
        Some(step) if stopped => session.engine.resume(step)?,
        _ => {}
    }
    let state = advance(session.engine.as_mut(), context, args)?;
    let text = describe(&mut session, context.root, &state);
    drop(session);
    if matches!(state, State::Ended(_)) {
        forget(context.scope);
    }
    text
}

pub fn breakpoints(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let shared = session(context.scope)?;
    let mut session = lock(&shared);
    let add = parse_points(context.root, args, "add")?;
    let remove = parse_points(context.root, args, "remove")?;
    let mut touched: Vec<PathBuf> = add.keys().chain(remove.keys()).cloned().collect();
    touched.sort();
    touched.dedup();
    let mut notes = Vec::new();
    for file in touched {
        let mut points = session.points.remove(&file).unwrap_or_default();
        for point in remove.get(&file).into_iter().flatten() {
            points.retain(|known| known.line != point.line);
        }
        for point in add.get(&file).into_iter().flatten() {
            points.retain(|known| known.line != point.line);
            points.push(point.clone());
        }
        notes.extend(session.engine.set_breakpoints(&file, &points)?);
        if !points.is_empty() {
            session.points.insert(file, points);
        }
    }
    let mut text = String::new();
    for (file, points) in &session.points {
        for point in points {
            let _ = write!(text, "{}:{}", relative(context.root, file), point.line);
            if let Some(condition) = &point.condition {
                let _ = write!(text, " if {condition}");
            }
            text.push('\n');
        }
    }
    if text.is_empty() {
        text.push_str("No breakpoints are set.\n");
    }
    for note in notes {
        let _ = writeln!(text, "Not confirmed, {note}");
    }
    Ok(text)
}

fn stopped_frame(session: &mut Session, args: &Value) -> Result<Frame, ToolError> {
    let state = session
        .engine
        .wait(Duration::ZERO, &CancellationToken::new());
    if !matches!(state, State::Stopped(_)) {
        return Err(invalid(
            "the program is not stopped. Pause it with debugger_step or set a breakpoint.",
        ));
    }
    let index = usize::try_from(args["frame"].as_u64().unwrap_or_default()).unwrap_or(usize::MAX);
    let frames = session.engine.frames()?;
    let count = frames.len();
    frames
        .into_iter()
        .nth(index)
        .ok_or_else(|| invalid(format!("there are {count} frames, numbered from 0")))
}

pub fn inspect(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let shared = session(context.scope)?;
    let mut session = lock(&shared);
    let frame = stopped_frame(&mut session, args)?;
    let mut variables = session.engine.scopes(&frame)?;
    let mut text = format!("{}\n", place(context.root, &frame));
    if let Some(path) = optional_string(args, "variable")? {
        for name in path.split('/').filter(|name| !name.is_empty()) {
            let found = variables
                .iter()
                .find(|variable| variable.name == name)
                .ok_or_else(|| invalid(format!("there is no {name} at {path}")))?;
            let _ = writeln!(text, "{name} = {}", clip(&found.value));
            let handle = found.handle.clone();
            variables = session.engine.children(&handle)?;
        }
    }
    list(&mut text, &variables);
    Ok(text)
}

pub fn evaluate(context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    let shared = session(context.scope)?;
    let mut session = lock(&shared);
    let frame = stopped_frame(&mut session, args)?;
    session
        .engine
        .evaluate(&frame, &string_arg(args, "expression")?)
}

pub fn stop(context: &ToolContext<'_>, _args: &Value) -> Result<String, ToolError> {
    session(context.scope)?;
    forget(context.scope);
    Ok("The program was stopped and the debugger closed.".to_owned())
}

fn clip(value: &str) -> String {
    let mut text: String = value.chars().take(VALUE_CHARS).collect();
    if text.len() < value.len() {
        text.push('…');
    }
    text.replace('\n', " ")
}

fn list(text: &mut String, variables: &[Variable]) {
    for variable in variables.iter().take(MAX_VARIABLES) {
        let _ = writeln!(text, "  {} = {}", variable.name, clip(&variable.value));
    }
    if variables.len() > MAX_VARIABLES {
        let _ = writeln!(text, "  and {} more", variables.len() - MAX_VARIABLES);
    }
}

fn inside(root: &Path, frame: &Frame) -> Option<PathBuf> {
    let file = frame.file.as_ref()?.canonicalize().ok()?;
    file.strip_prefix(root.canonicalize().ok()?)
        .ok()
        .map(Path::to_path_buf)
}

fn place(root: &Path, frame: &Frame) -> String {
    let inside = inside(root, frame).map(|file| file.to_string_lossy().replace('\\', "/"));
    match (inside, &frame.file) {
        (Some(file), _) => format!("{} at {file}:{}", frame.name, frame.line),
        (None, Some(file)) => format!("{} at {}:{}", frame.name, file.display(), frame.line),
        (None, None) => frame.name.clone(),
    }
}

fn source(root: &Path, frame: &Frame) -> Option<String> {
    let content = std::fs::read_to_string(root.join(inside(root, frame)?)).ok()?;
    let first = frame.line.saturating_sub(SOURCE_AROUND).max(1);
    let mut text = String::new();
    for (number, line) in (1_u64..)
        .zip(content.lines())
        .skip(usize::try_from(first - 1).ok()?)
        .take(usize::try_from(SOURCE_AROUND * 2 + 1).ok()?)
    {
        let mark = if number == frame.line { '>' } else { ' ' };
        let _ = writeln!(text, "{mark} {number} | {line}");
    }
    Some(text)
}

fn describe(session: &mut Session, root: &Path, state: &State) -> Result<String, ToolError> {
    let mut text = match state {
        State::Running => {
            "The program is still running. Wait again or pause it with debugger_step.\n".to_owned()
        }
        State::Ended(None) => "The program ended.\n".to_owned(),
        State::Ended(Some(code)) => format!("The program ended with exit code {code}.\n"),
        State::Stopped(reason) => format!("Stopped: {reason}.\n"),
    };
    if matches!(state, State::Stopped(_)) {
        let frames = session.engine.frames()?;
        if let Some(top) = frames.first() {
            let _ = writeln!(text, "{}", place(root, top));
            text.extend(source(root, top));
            let variables = session.engine.scopes(top).unwrap_or_default();
            if !variables.is_empty() {
                text.push_str("Variables:\n");
                list(&mut text, &variables);
            }
        }
        if frames.len() > 1 {
            text.push_str("Called from:\n");
            for (index, frame) in frames.iter().enumerate().skip(1).take(10) {
                let _ = writeln!(text, "  {index}: {}", place(root, frame));
            }
        }
    }
    if matches!(state, State::Ended(_)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let output = session.log.take();
    if !output.trim().is_empty() {
        let _ = write!(text, "Program output:\n{}", output.trim_end());
    }
    Ok(text.trim_end().to_owned())
}

#[cfg(test)]
mod tests;
