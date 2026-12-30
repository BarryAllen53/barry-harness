use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, ErrorKind},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tungstenite::{Error, Message, WebSocket};

use super::{
    Engine, Frame, Launch, Log, Point, REQUEST_LIMIT, State, Step, Variable, collect, failed, kill,
    plain,
};
use crate::guard::ToolError;

pub struct Node {
    child: Child,
    socket: Option<WebSocket<TcpStream>>,
    events: VecDeque<Value>,
    sequence: u64,
    state: State,
    frames: Vec<Value>,
    set: Vec<(PathBuf, String)>,
    scripts: HashMap<String, String>,
}

impl Node {
    pub fn start(launch: &Launch, log: Log) -> Result<Self, ToolError> {
        let mut command = Command::new(bh_process::resolve_program("node"));
        bh_process::quiet_std(&mut command);
        let mut child = command
            .arg("--inspect-brk=127.0.0.1:0")
            .arg(plain(&launch.program))
            .args(&launch.args)
            .current_dir(plain(&launch.root))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| failed(format!("node could not start: {error}. Install Node.js.")))?;
        if let Some(stdout) = child.stdout.take() {
            collect(stdout, log.clone());
        }
        let (sender, address) = mpsc::channel();
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if let Some(found) = line.strip_prefix("Debugger listening on ") {
                        sender.send(found.trim().to_owned()).ok();
                    } else if !line.starts_with("For help, see: https://nodejs.org")
                        && !line.starts_with("Debugger attached")
                        && !line.starts_with("Waiting for the debugger to disconnect")
                    {
                        log.push(&format!("{line}\n"));
                    }
                }
            });
        }
        let mut node = Self {
            child,
            socket: None,
            events: VecDeque::new(),
            sequence: 0,
            state: State::Running,
            frames: Vec::new(),
            set: Vec::new(),
            scripts: HashMap::new(),
        };
        let begun = address
            .recv_timeout(REQUEST_LIMIT)
            .map_err(|_| failed("node did not open its debugger port"))
            .and_then(|address| node.begin(&address, launch));
        if let Err(error) = begun {
            kill(&mut node.child);
            return Err(error);
        }
        Ok(node)
    }

    fn begin(&mut self, address: &str, launch: &Launch) -> Result<(), ToolError> {
        let refused = |error: &dyn std::fmt::Display| {
            failed(format!("node refused the debugger connection: {error}"))
        };
        let host = address
            .strip_prefix("ws://")
            .and_then(|rest| rest.split('/').next())
            .ok_or_else(|| refused(&address))?;
        let stream = TcpStream::connect(host).map_err(|error| refused(&error))?;
        stream
            .set_read_timeout(Some(REQUEST_LIMIT))
            .map_err(|error| refused(&error))?;
        let (socket, _) = tungstenite::client(address, stream).map_err(|error| refused(&error))?;
        socket
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(50)))
            .map_err(|error| refused(&error))?;
        self.socket = Some(socket);
        self.request("Runtime.enable", &json!({}))?;
        self.request("Debugger.enable", &json!({}))?;
        for (file, points) in &launch.points {
            self.set_breakpoints(file, points)?;
        }
        self.request("Runtime.runIfWaitingForDebugger", &json!({}))?;
        self.wait(REQUEST_LIMIT, &CancellationToken::new());
        Ok(())
    }

    fn read(&mut self) -> Option<Value> {
        let socket = self.socket.as_mut()?;
        match socket.read() {
            Ok(Message::Text(text)) => serde_json::from_str(text.as_str()).ok(),
            Ok(_) => None,
            Err(Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                None
            }
            Err(_) => {
                self.socket = None;
                None
            }
        }
    }

    fn request(&mut self, method: &str, params: &Value) -> Result<Value, ToolError> {
        self.sequence += 1;
        let id = self.sequence;
        let text = json!({ "id": id, "method": method, "params": params }).to_string();
        self.socket
            .as_mut()
            .ok_or_else(|| failed("the program has ended"))?
            .send(Message::text(text))
            .map_err(|error| failed(format!("node stopped listening: {error}")))?;
        let deadline = Instant::now() + REQUEST_LIMIT;
        while Instant::now() < deadline && self.socket.is_some() {
            let Some(message) = self.read() else {
                continue;
            };
            if message["id"] == id {
                return match message["error"]["message"].as_str() {
                    Some(error) => Err(failed(error)),
                    None => Ok(message["result"].clone()),
                };
            }
            self.events.push_back(message);
        }
        Err(failed("node did not answer in time"))
    }

    fn take_events(&mut self) {
        while let Some(event) = self.events.pop_front() {
            match event["method"].as_str().unwrap_or_default() {
                "Debugger.paused" => {
                    let params = &event["params"];
                    self.frames = params["callFrames"].as_array().cloned().unwrap_or_default();
                    self.frames.retain(|frame| {
                        !script_of(&self.scripts, frame).is_some_and(|url| url.starts_with("node:"))
                    });
                    let hit = params["hitBreakpoints"]
                        .as_array()
                        .is_some_and(|hit| !hit.is_empty());
                    let reason = match params["reason"].as_str().unwrap_or_default() {
                        _ if hit => "breakpoint",
                        "Break on start" => "entry",
                        "exception" | "promiseRejection" => "exception",
                        _ => "step",
                    };
                    self.state = State::Stopped(reason.to_owned());
                }
                "Debugger.scriptParsed" => {
                    let params = &event["params"];
                    if let (Some(id), Some(url)) =
                        (params["scriptId"].as_str(), params["url"].as_str())
                    {
                        self.scripts.insert(id.to_owned(), url.to_owned());
                    }
                }
                "Debugger.resumed" => self.state = State::Running,
                "Runtime.executionContextDestroyed" => self.socket = None,
                _ => {}
            }
        }
        if self.socket.is_none() && !matches!(self.state, State::Ended(_)) {
            let deadline = Instant::now() + Duration::from_secs(5);
            let code = loop {
                match self.child.try_wait() {
                    Ok(Some(status)) => break status.code().map(i64::from),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    _ => break None,
                }
            };
            self.state = State::Ended(code);
        }
    }
}

fn script_of<'a>(scripts: &'a HashMap<String, String>, frame: &Value) -> Option<&'a str> {
    scripts
        .get(frame["location"]["scriptId"].as_str()?)
        .map(String::as_str)
}

fn shown(object: &Value) -> String {
    if object["type"] == "string" {
        return object["value"].to_string();
    }
    if let Some(preview) = object["preview"]["properties"].as_array() {
        let array = object["subtype"] == "array";
        let items: Vec<String> = preview
            .iter()
            .map(|item| {
                let value = item["value"].as_str().unwrap_or_default();
                if array {
                    value.to_owned()
                } else {
                    format!("{}: {value}", item["name"].as_str().unwrap_or_default())
                }
            })
            .collect();
        let name = object["description"].as_str().unwrap_or("Object");
        return format!("{name} {{{}}}", items.join(", "));
    }
    ["unserializableValue", "description"]
        .iter()
        .find_map(|key| object[*key].as_str())
        .map_or_else(
            || {
                object
                    .get("value")
                    .map_or_else(|| "undefined".to_owned(), Value::to_string)
            },
            str::to_owned,
        )
}

fn url_pattern(file: &Path) -> Option<String> {
    let url = reqwest::Url::from_file_path(plain(file)).ok()?;
    let rest = url.as_str().strip_prefix("file:///")?;
    let (drive, rest) = rest.split_at_checked(1)?;
    Some(format!(
        "^file:///[{}{}]{}$",
        drive.to_lowercase(),
        drive.to_uppercase(),
        regex::escape(rest)
    ))
}

impl Engine for Node {
    fn set_breakpoints(&mut self, file: &Path, points: &[Point]) -> Result<Vec<String>, ToolError> {
        let old: Vec<String> = self
            .set
            .extract_if(.., |(known, _)| known == file)
            .map(|(_, id)| id)
            .collect();
        for id in old {
            self.request("Debugger.removeBreakpoint", &json!({ "breakpointId": id }))?;
        }
        let pattern = url_pattern(file).ok_or_else(|| failed("the file has no address"))?;
        let mut notes = Vec::new();
        for point in points {
            let set = self.request(
                "Debugger.setBreakpointByUrl",
                &json!({
                    "lineNumber": point.line.saturating_sub(1),
                    "urlRegex": pattern,
                    "condition": point.condition.clone().unwrap_or_default(),
                }),
            )?;
            if let Some(id) = set["breakpointId"].as_str() {
                self.set.push((file.to_path_buf(), id.to_owned()));
            }
            if set["locations"].as_array().is_none_or(Vec::is_empty) {
                notes.push(format!("line {}: not loaded yet", point.line));
            }
        }
        Ok(notes)
    }

    fn resume(&mut self, step: Step) -> Result<(), ToolError> {
        let method = match step {
            Step::Continue => "Debugger.resume",
            Step::Over => "Debugger.stepOver",
            Step::Into => "Debugger.stepInto",
            Step::Out => "Debugger.stepOut",
            Step::Pause => {
                self.request("Debugger.pause", &json!({}))?;
                return Ok(());
            }
        };
        self.state = State::Running;
        self.request(method, &json!({})).map(|_| ())
    }

    fn wait(&mut self, limit: Duration, cancel: &CancellationToken) -> State {
        let deadline = Instant::now() + limit;
        loop {
            self.take_events();
            if self.state != State::Running || cancel.is_cancelled() || Instant::now() >= deadline {
                return self.state.clone();
            }
            if let Some(message) = self.read() {
                self.events.push_back(message);
            }
        }
    }

    fn frames(&mut self) -> Result<Vec<Frame>, ToolError> {
        Ok(self
            .frames
            .iter()
            .enumerate()
            .map(|(index, frame)| Frame {
                name: frame["functionName"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("(anonymous)")
                    .to_owned(),
                file: script_of(&self.scripts, frame)
                    .and_then(|url| reqwest::Url::parse(url).ok())
                    .and_then(|url| url.to_file_path().ok()),
                line: frame["location"]["lineNumber"]
                    .as_u64()
                    .map_or(0, |line| line + 1),
                id: json!(index),
            })
            .collect())
    }

    fn scopes(&mut self, frame: &Frame) -> Result<Vec<Variable>, ToolError> {
        let index = usize::try_from(frame.id.as_u64().unwrap_or_default()).unwrap_or_default();
        let scopes: Vec<Value> = self
            .frames
            .get(index)
            .and_then(|frame| frame["scopeChain"].as_array())
            .into_iter()
            .flatten()
            .filter(|scope| {
                matches!(
                    scope["type"].as_str(),
                    Some("local" | "block" | "closure" | "catch" | "module")
                )
            })
            .map(|scope| scope["object"]["objectId"].clone())
            .collect();
        let mut found: Vec<Variable> = Vec::new();
        for scope in scopes {
            for variable in self.children(&scope)? {
                let wrapper = ["require", "module", "exports", "__filename", "__dirname"]
                    .contains(&variable.name.as_str());
                if !wrapper && !found.iter().any(|known| known.name == variable.name) {
                    found.push(variable);
                }
            }
        }
        Ok(found)
    }

    fn children(&mut self, handle: &Value) -> Result<Vec<Variable>, ToolError> {
        if handle.is_null() {
            return Ok(Vec::new());
        }
        let result = self.request(
            "Runtime.getProperties",
            &json!({ "objectId": handle, "ownProperties": true, "generatePreview": true }),
        )?;
        Ok(result["result"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|property| property["value"].is_object())
            .map(|property| Variable {
                name: property["name"].as_str().unwrap_or_default().to_owned(),
                value: shown(&property["value"]),
                handle: property["value"]["objectId"].clone(),
            })
            .collect())
    }

    fn evaluate(&mut self, frame: &Frame, expression: &str) -> Result<String, ToolError> {
        let index = usize::try_from(frame.id.as_u64().unwrap_or_default()).unwrap_or_default();
        let id = self
            .frames
            .get(index)
            .map(|frame| frame["callFrameId"].clone())
            .ok_or_else(|| failed("the program is not stopped"))?;
        let result = self.request(
            "Debugger.evaluateOnCallFrame",
            &json!({ "callFrameId": id, "expression": expression, "generatePreview": true }),
        )?;
        if let Some(error) = result["exceptionDetails"]["exception"]["description"].as_str() {
            return Err(failed(error));
        }
        Ok(shown(&result["result"]))
    }

    fn close(&mut self) {
        self.socket = None;
        kill(&mut self.child);
    }
}
