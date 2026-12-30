use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    Engine, Frame, Launch, Log, Point, REQUEST_LIMIT, State, Step, Variable, collect, failed,
    invalid, kill, plain,
};
use crate::guard::ToolError;

const ENTRY_GRACE: Duration = Duration::from_secs(2);
const ENDED_WHILE_RESUMING: &str = "<collected>";

const MAX_MESSAGE: usize = 32 * 1024 * 1024;

pub struct Adapter {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub help: &'static str,
    pub over_network: bool,
    pub launch: Value,
}

pub struct Dap {
    child: Child,
    output: Box<dyn Write + Send>,
    incoming: Receiver<Value>,
    events: VecDeque<Value>,
    sequence: u64,
    thread: u64,
    state: State,
    log: Log,
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some(value) = header.strip_prefix("Content-Length:") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length.filter(|length| *length <= MAX_MESSAGE)?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

impl Dap {
    pub fn start(adapter: &Adapter, launch: &Launch, log: Log) -> Result<Self, ToolError> {
        let missing = |error: &dyn std::fmt::Display| {
            failed(format!(
                "the debugger could not start: {error}. {}",
                adapter.help
            ))
        };
        let mut command = Command::new(&adapter.program);
        bh_process::quiet_std(&mut command);
        let mut child = command
            .args(&adapter.args)
            .current_dir(plain(&launch.root))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| missing(&error))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            kill(&mut child);
            return Err(failed("the debugger has no pipes"));
        };
        collect(stderr, log.clone());
        let connected = if adapter.over_network {
            connect(stdout, &log).map(|stream| {
                let reader = stream.try_clone()?;
                Ok((
                    Box::new(reader) as Box<dyn Read + Send>,
                    Box::new(stream) as Box<dyn Write + Send>,
                ))
            })
        } else {
            Ok(Ok((
                Box::new(stdout) as Box<dyn Read + Send>,
                Box::new(stdin) as Box<dyn Write + Send>,
            )))
        };
        let (input, output) = match connected {
            Ok(Ok(streams)) => streams,
            Ok(Err(error)) => {
                let error: std::io::Error = error;
                kill(&mut child);
                return Err(missing(&error));
            }
            Err(error) => {
                kill(&mut child);
                return Err(missing(&error));
            }
        };
        let (sender, incoming) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(input);
            while let Some(message) = read_message(&mut reader) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        let mut dap = Self {
            child,
            output,
            incoming,
            events: VecDeque::new(),
            sequence: 0,
            thread: 0,
            state: State::Running,
            log,
        };
        match dap.begin(adapter, launch) {
            Ok(()) => Ok(dap),
            Err(error) => {
                let told = dap.log.take();
                kill(&mut dap.child);
                Err(missing(&format!("{} {}", error.message, told.trim())))
            }
        }
    }

    fn begin(&mut self, adapter: &Adapter, launch: &Launch) -> Result<(), ToolError> {
        self.request(
            "initialize",
            &json!({
                "clientID": "barry-harness",
                "adapterID": "barry-harness",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path",
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
            }),
        )?;
        let mut options = adapter.launch.clone();
        for (key, value) in [
            ("program", json!(plain(&launch.program))),
            ("args", json!(launch.args)),
            ("cwd", json!(plain(&launch.root))),
            ("stopOnEntry", json!(launch.points.is_empty())),
            (
                "stopAtBeginningOfMainSubprogram",
                json!(launch.points.is_empty()),
            ),
        ] {
            if options.get(key).is_none() {
                options[key] = value;
            }
        }
        if let Some(extra) = launch.options.as_object() {
            for (key, value) in extra {
                options[key] = value.clone();
            }
        }
        let started = self.send("launch", &options)?;
        let deadline = Instant::now() + REQUEST_LIMIT;
        while !self
            .events
            .iter()
            .any(|event| event["event"] == "initialized")
        {
            let message = self.next(deadline)?;
            if message["type"] == "response"
                && message["request_seq"] == started
                && message["success"] == false
            {
                return Err(refusal(&message));
            }
            self.keep(message)?;
        }
        for (file, points) in &launch.points {
            self.set_breakpoints(file, points)?;
        }
        self.request("setExceptionBreakpoints", &json!({ "filters": [] }))
            .ok();
        self.request("configurationDone", &json!({}))?;
        Ok(())
    }

    fn send(&mut self, command: &str, arguments: &Value) -> Result<u64, ToolError> {
        self.sequence += 1;
        self.write(&json!({
            "seq": self.sequence, "type": "request", "command": command, "arguments": arguments,
        }))?;
        Ok(self.sequence)
    }

    fn write(&mut self, message: &Value) -> Result<(), ToolError> {
        let body = message.to_string();
        write!(self.output, "Content-Length: {}\r\n\r\n{body}", body.len())
            .and_then(|()| self.output.flush())
            .map_err(|error| failed(format!("the debugger stopped listening: {error}")))
    }

    fn next(&mut self, deadline: Instant) -> Result<Value, ToolError> {
        self.incoming
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| {
                failed(match error {
                    RecvTimeoutError::Timeout => "the debugger did not answer in time",
                    RecvTimeoutError::Disconnected => "the debugger ended",
                })
            })
    }

    fn request(&mut self, command: &str, arguments: &Value) -> Result<Value, ToolError> {
        let sequence = self.send(command, arguments)?;
        let deadline = Instant::now() + REQUEST_LIMIT;
        loop {
            let message = self.next(deadline)?;
            if message["type"] == "response" && message["request_seq"] == sequence {
                return if message["success"] == true {
                    Ok(message["body"].clone())
                } else {
                    Err(refusal(&message))
                };
            }
            self.keep(message)?;
        }
    }

    fn keep(&mut self, message: Value) -> Result<(), ToolError> {
        match message["type"].as_str() {
            Some("event") => self.events.push_back(message),
            Some("request") => {
                self.sequence += 1;
                let answer = json!({
                    "seq": self.sequence, "type": "response", "request_seq": message["seq"],
                    "command": message["command"], "success": false,
                    "message": "not supported",
                });
                self.write(&answer)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn take_events(&mut self) {
        while let Some(event) = self.events.pop_front() {
            let body = &event["body"];
            match event["event"].as_str().unwrap_or_default() {
                "output" if body["category"] != "telemetry" => {
                    self.log.push(body["output"].as_str().unwrap_or_default());
                }
                "stopped" => {
                    self.thread = body["threadId"].as_u64().unwrap_or(self.thread);
                    let reason = ["description", "reason"]
                        .iter()
                        .find_map(|key| body[*key].as_str())
                        .unwrap_or("stopped");
                    let detail = body["text"].as_str().filter(|text| *text != reason);
                    self.state =
                        State::Stopped(detail.map_or_else(
                            || reason.to_owned(),
                            |detail| format!("{reason}: {detail}"),
                        ));
                }
                "continued" => self.state = State::Running,
                "exited" => self.state = State::Ended(body["exitCode"].as_i64()),
                "terminated" if !matches!(self.state, State::Ended(_)) => {
                    self.state = State::Ended(None);
                }
                _ => {}
            }
        }
    }
}

fn connect(stdout: impl Read + Send + 'static, log: &Log) -> Result<TcpStream, ToolError> {
    let (sender, address) = mpsc::channel();
    let log = log.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((_, found)) = line.split_once("listening at:") {
                sender.send(found.trim().to_owned()).ok();
            } else {
                log.push(&format!("{line}\n"));
            }
        }
    });
    let address = address
        .recv_timeout(REQUEST_LIMIT)
        .map_err(|_| failed("it did not open its port"))?;
    TcpStream::connect(&address).map_err(|error| failed(error.to_string()))
}

fn refusal(message: &Value) -> ToolError {
    let error = &message["body"]["error"];
    let mut detail = error["format"]
        .as_str()
        .or_else(|| message["message"].as_str())
        .unwrap_or("the debugger refused the request")
        .to_owned();
    for (name, value) in error["variables"].as_object().into_iter().flatten() {
        detail = detail.replace(&format!("{{{name}}}"), value.as_str().unwrap_or_default());
    }
    failed(detail)
}

impl Engine for Dap {
    fn entry_grace(&self) -> Duration {
        ENTRY_GRACE
    }

    fn set_breakpoints(&mut self, file: &Path, points: &[Point]) -> Result<Vec<String>, ToolError> {
        let wanted: Vec<Value> = points
            .iter()
            .map(|point| {
                let mut wanted = json!({ "line": point.line });
                if let Some(condition) = &point.condition {
                    wanted["condition"] = json!(condition);
                }
                wanted
            })
            .collect();
        let path = plain(file);
        let body = self.request(
            "setBreakpoints",
            &json!({
                "source": { "path": path, "name": path.file_name().map(std::ffi::OsStr::to_string_lossy) },
                "breakpoints": wanted,
            }),
        )?;
        Ok(points
            .iter()
            .zip(body["breakpoints"].as_array().into_iter().flatten())
            .filter(|(_, set)| set["verified"] != true)
            .map(|(point, set)| {
                let reason = set["message"].as_str().unwrap_or("not loaded yet");
                format!("line {}: {reason}", point.line)
            })
            .collect())
    }

    fn resume(&mut self, step: Step) -> Result<(), ToolError> {
        let thread = json!({ "threadId": self.thread });
        let command = match step {
            Step::Continue => "continue",
            Step::Over => "next",
            Step::Into => "stepIn",
            Step::Out => "stepOut",
            Step::Pause => {
                if self.thread == 0 {
                    let threads = self.request("threads", &json!({}))?;
                    self.thread = threads["threads"][0]["id"].as_u64().unwrap_or(1);
                }
                let thread = json!({ "threadId": self.thread });
                self.request("pause", &thread)?;
                return Ok(());
            }
        };
        let before = std::mem::replace(&mut self.state, State::Running);
        match self.request(command, &thread) {
            Err(error) if !error.message.contains(ENDED_WHILE_RESUMING) => {
                self.state = before;
                Err(error)
            }
            _ => Ok(()),
        }
    }

    fn wait(&mut self, limit: Duration, cancel: &CancellationToken) -> State {
        let deadline = Instant::now() + limit;
        loop {
            self.take_events();
            if self.state != State::Running || cancel.is_cancelled() || Instant::now() >= deadline {
                return self.state.clone();
            }
            match self.incoming.recv_timeout(Duration::from_millis(100)) {
                Ok(message) => {
                    self.keep(message).ok();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.take_events();
                    if self.state == State::Running {
                        self.state = State::Ended(None);
                    }
                }
            }
        }
    }

    fn frames(&mut self) -> Result<Vec<Frame>, ToolError> {
        let thread = self.thread;
        let body = self.request("stackTrace", &json!({ "threadId": thread, "levels": 30 }))?;
        Ok(body["stackFrames"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|frame| Frame {
                name: frame["name"].as_str().unwrap_or("?").to_owned(),
                file: frame["source"]["path"].as_str().map(PathBuf::from),
                line: frame["line"].as_u64().unwrap_or_default(),
                id: frame["id"].clone(),
            })
            .collect())
    }

    fn scopes(&mut self, frame: &Frame) -> Result<Vec<Variable>, ToolError> {
        let body = self.request("scopes", &json!({ "frameId": frame.id }))?;
        let mut found = Vec::new();
        for scope in body["scopes"].as_array().into_iter().flatten() {
            let name = scope["name"].as_str().unwrap_or_default();
            let hidden = scope["expensive"] == true
                || ["global", "register", "static"]
                    .iter()
                    .any(|word| name.to_lowercase().contains(word));
            if !hidden {
                found.extend(self.children(&scope["variablesReference"])?);
            }
        }
        Ok(found)
    }

    fn children(&mut self, handle: &Value) -> Result<Vec<Variable>, ToolError> {
        if handle.as_u64().unwrap_or_default() == 0 {
            return Ok(Vec::new());
        }
        let body = self.request("variables", &json!({ "variablesReference": handle }))?;
        Ok(body["variables"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|variable| Variable {
                name: variable["name"].as_str().unwrap_or_default().to_owned(),
                value: variable["value"].as_str().unwrap_or_default().to_owned(),
                handle: variable["variablesReference"].clone(),
            })
            .collect())
    }

    fn evaluate(&mut self, frame: &Frame, expression: &str) -> Result<String, ToolError> {
        let body = self.request(
            "evaluate",
            &json!({ "expression": expression, "frameId": frame.id, "context": "watch" }),
        )?;
        body["result"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("the expression has no result"))
    }

    fn close(&mut self) {
        if self
            .send("disconnect", &json!({ "terminateDebuggee": true }))
            .is_ok()
        {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        kill(&mut self.child);
    }
}
