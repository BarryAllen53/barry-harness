use std::{
    collections::HashMap,
    fmt::Write as _,
    io::{Read, Write},
    num::NonZeroU16,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use bh_types::ErrorCode;
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::Value;
use tokio::{sync::watch, time::Instant};
use tokio_util::sync::CancellationToken;

use crate::{Shell, ToolContext, guard::ToolError};

const MAX_PER_SCOPE: usize = 8;
const SCROLLBACK: usize = 2_000;
const MAX_TEXT: usize = 64 * 1024;
const QUIET: Duration = Duration::from_millis(500);
const START_WAIT_MS: u64 = 10_000;
const DEFAULT_WAIT_MS: u64 = 5_000;
const DEFAULT_MATCH_WAIT_MS: u64 = 30_000;
const MAX_WAIT_MS: u64 = 600_000;

type Shared = Arc<Terminal>;

struct Terminal {
    title: String,
    parser: Mutex<vt100::Parser<Replies>>,
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: Option<u32>,
    exit: Mutex<Option<u32>>,
    changes: watch::Sender<u64>,
}

#[derive(Default)]
struct Replies(Vec<u8>);

impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        private: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        kind: char,
    ) {
        let first = params.first().and_then(|param| param.first()).copied();
        match (private, kind, first) {
            (None, 'n', Some(6)) => {
                let (row, column) = screen.cursor_position();
                self.0
                    .extend(format!("\x1b[{};{}R", row + 1, column + 1).into_bytes());
            }
            (None, 'n', Some(5)) => self.0.extend(b"\x1b[0n"),
            (None, 'c', None | Some(0)) => self.0.extend(b"\x1b[?1;2c"),
            _ => {}
        }
    }
}

fn lock<T: ?Sized>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

fn terminals() -> &'static Mutex<HashMap<(String, String), Shared>> {
    static TERMINALS: OnceLock<Mutex<HashMap<(String, String), Shared>>> = OnceLock::new();
    TERMINALS.get_or_init(Mutex::default)
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolInvalidInput, message)
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::ToolFailed, message)
}

impl Terminal {
    fn running(&self) -> bool {
        lock(&self.exit).is_none()
    }

    fn touch(&self) {
        self.changes.send_modify(|count| *count += 1);
    }

    fn write(&self, bytes: Vec<u8>) -> bool {
        lock(&self.input)
            .as_ref()
            .is_some_and(|input| input.send(bytes).is_ok())
    }

    fn close(&self) {
        if self.running() {
            #[cfg(windows)]
            if let Some(pid) = self.pid {
                let mut command = std::process::Command::new("taskkill");
                bh_process::quiet_std(&mut command);
                let _ = command
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            let _ = lock(&self.killer).kill();
        }
        lock(&self.input).take();
        lock(&self.master).take();
    }

    fn state(&self) -> String {
        match *lock(&self.exit) {
            None => "running".to_owned(),
            Some(code) => format!("exited with code {code}"),
        }
    }

    fn text(&self, lines: Option<usize>) -> String {
        let mut parser = lock(&self.parser);
        let screen = parser.screen_mut();
        let (height, _) = screen.size();
        let rows = history(screen, lines.unwrap_or(usize::from(height.get())));
        let first = rows.iter().position(|row| !row.is_empty());
        let last = rows.iter().rposition(|row| !row.is_empty());
        match (first, last) {
            (Some(first), Some(last)) => rows[first..=last].join("\n"),
            _ => String::new(),
        }
    }

    fn describe(&self, id: &str, lines: Option<usize>) -> String {
        let (rows, columns, cursor, full) = {
            let parser = lock(&self.parser);
            let screen = parser.screen();
            let (rows, columns) = screen.size();
            (
                rows,
                columns,
                screen.cursor_position(),
                screen.alternate_screen(),
            )
        };
        let mut text = format!(
            "Terminal {id} is {}. {columns} columns, {rows} rows, cursor on row {}, column {}.",
            self.state(),
            cursor.0 + 1,
            cursor.1 + 1
        );
        if full {
            text.push_str(" A full-screen program is open.");
        }
        let shown = self.text(lines);
        let _ = write!(
            text,
            "\n\n{}",
            if shown.is_empty() {
                "The screen is empty."
            } else {
                &shown
            }
        );
        text
    }
}

fn history(screen: &mut vt100::Screen, lines: usize) -> Vec<String> {
    let (height, columns) = screen.size();
    let height = usize::from(height.get());
    let past = screen.scrollback_len();
    let total = past + height;
    let mut at = total.saturating_sub(lines);
    let mut found = Vec::with_capacity(total - at);
    while at < total {
        let top = at.min(past);
        screen.set_scrollback(past - top);
        let page: Vec<String> = screen
            .rows(0, columns.get())
            .skip(at - top)
            .map(|row| row.trim_end().to_owned())
            .collect();
        if page.is_empty() {
            break;
        }
        at += page.len();
        found.extend(page);
    }
    screen.set_scrollback(0);
    found
}

fn find(scope: &str, args: &Value) -> Result<(String, Shared), ToolError> {
    let id = args["terminal"].as_str().unwrap_or_default().trim();
    lock(terminals())
        .get(&(scope.to_owned(), id.to_owned()))
        .map(|terminal| (id.to_owned(), Arc::clone(terminal)))
        .ok_or_else(|| {
            invalid(format!(
                "there is no terminal called {id:?}. Use terminal_list to see the open ones."
            ))
        })
}

fn size(args: &Value, key: &str, default: u16, range: (u64, u64)) -> NonZeroU16 {
    let value = args[key]
        .as_u64()
        .map(|value| value.clamp(range.0, range.1))
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(default);
    NonZeroU16::new(value).unwrap_or(NonZeroU16::MIN)
}

fn launch(shell: Shell, command: Option<&str>) -> Result<(String, Vec<String>), ToolError> {
    let shell = shell.resolve();
    let own = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
    let (program, args): (&str, Vec<String>) = match (shell, command) {
        (Shell::Cmd, None) => ("cmd", own(&["/D"])),
        (Shell::Cmd, Some(command)) => {
            let path = shell.write_script(command, "terminal")?;
            return crate::elevation::wrap(
                "cmd".to_owned(),
                vec!["/C".to_owned(), path.to_string_lossy().into_owned()],
            );
        }
        (Shell::Bash, None) => ("bash", own(&["-i"])),
        (Shell::Bash, Some(command)) => ("bash", own(&["-lc", command])),
        (shell, command) => {
            let program = if shell == Shell::PowerShell {
                "powershell"
            } else {
                "pwsh"
            };
            let mut args: Vec<String> = own(&["-NoLogo", "-NoProfile"]);
            if let Some(command) = command {
                args.push("-Command".to_owned());
                args.push(command.to_owned());
            }
            (program, args)
        }
    };
    crate::elevation::wrap(program.to_owned(), args)
}

fn make_room(scope: &str) -> Result<(), ToolError> {
    let mut all = lock(terminals());
    let mine: Vec<_> = all
        .iter()
        .filter(|((owner, _), _)| owner == scope)
        .map(|(key, terminal)| (key.clone(), terminal.running()))
        .collect();
    if mine.len() < MAX_PER_SCOPE {
        return Ok(());
    }
    let Some((finished, _)) = mine.into_iter().find(|(_, running)| !running) else {
        return Err(invalid(format!(
            "{MAX_PER_SCOPE} terminals are already open. Close one with terminal_close first."
        )));
    };
    all.remove(&finished);
    Ok(())
}

fn open(context: &ToolContext<'_>, args: &Value) -> Result<(String, Shared), ToolError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if crate::sandbox::enabled() {
        return Err(failed(
            "terminals cannot run inside the command sandbox. Use run_shell, or ask the user to turn the sandbox off in Settings.",
        ));
    }
    make_room(context.scope)?;
    let command = args["command"]
        .as_str()
        .map(str::trim)
        .filter(|command| !command.is_empty())
        .map(crate::attribution::shell_command)
        .transpose()?;
    let shell = command
        .as_deref()
        .map_or(context.shell, |command| context.shell.for_command(command));
    let rows = size(args, "rows", 30, (5, 200));
    let columns = size(args, "columns", 120, (20, 400));
    let (program, arguments) = launch(shell, command.as_deref())?;
    let mut builder = CommandBuilder::new(bh_process::resolve_program(&program));
    builder.args(&arguments);
    builder.cwd(
        crate::shell::chosen_folder(context.root, args)?
            .as_deref()
            .unwrap_or(context.root),
    );
    builder.env("TERM", "xterm-256color");
    let mut credited = tokio::process::Command::new(&program);
    bh_process::attribute_commits(&mut credited);
    for (key, value) in credited.as_std().get_envs() {
        if let Some(value) = value {
            builder.env(key, value);
        }
    }
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: rows.get(),
            cols: columns.get(),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| failed(format!("a terminal could not be opened: {error}")))?;
    let mut child = pair
        .slave
        .spawn_command(builder)
        .map_err(|error| failed(format!("{program} could not start: {error}")))?;
    drop(pair.slave);
    let streams = pair
        .master
        .try_clone_reader()
        .and_then(|reader| Ok((reader, pair.master.take_writer()?)));
    let (reader, writer) = match streams {
        Ok(streams) => streams,
        Err(error) => {
            let _ = child.kill();
            return Err(failed(format!("the terminal is not usable: {error}")));
        }
    };
    let (input, typed) = mpsc::channel::<Vec<u8>>();
    let terminal = Arc::new(Terminal {
        title: command.map_or(program, std::borrow::Cow::into_owned),
        parser: Mutex::new(vt100::Parser::new_with_callbacks(
            rows,
            columns,
            SCROLLBACK,
            Replies::default(),
        )),
        input: Mutex::new(Some(input)),
        master: Mutex::new(Some(pair.master)),
        killer: Mutex::new(child.clone_killer()),
        pid: child.process_id(),
        exit: Mutex::new(None),
        changes: watch::Sender::new(0),
    });
    attend(&terminal, child, reader, writer, typed);
    let id = format!("term-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    lock(terminals()).insert(
        (context.scope.to_owned(), id.clone()),
        Arc::clone(&terminal),
    );
    Ok((id, terminal))
}

fn attend(
    terminal: &Shared,
    mut child: Box<dyn Child + Send + Sync>,
    mut reader: Box<dyn Read + Send>,
    mut writer: Box<dyn Write + Send>,
    typed: mpsc::Receiver<Vec<u8>>,
) {
    std::thread::spawn(move || {
        for bytes in typed {
            if writer
                .write_all(&bytes)
                .and_then(|()| writer.flush())
                .is_err()
            {
                break;
            }
        }
    });
    let (drained, finished) = mpsc::channel::<()>();
    let screen = Arc::clone(terminal);
    std::thread::spawn(move || {
        let mut buffer = [0; 8192];
        while let Ok(count @ 1..) = reader.read(&mut buffer) {
            let replies = {
                let mut parser = lock(&screen.parser);
                parser.process(&buffer[..count]);
                std::mem::take(&mut parser.callbacks_mut().0)
            };
            if !replies.is_empty() {
                screen.write(replies);
            }
            screen.touch();
        }
        drop(drained);
    });
    let owner = Arc::clone(terminal);
    std::thread::spawn(move || {
        let code = child.wait().map_or(1, |status| status.exit_code());
        std::thread::sleep(Duration::from_millis(200));
        lock(&owner.input).take();
        lock(&owner.master).take();
        let _ = finished.recv_timeout(Duration::from_secs(2));
        *lock(&owner.exit) = Some(code);
        owner.touch();
    });
}

async fn settle(
    terminal: &Terminal,
    mut seen: watch::Receiver<u64>,
    wait: Duration,
    text: Option<&str>,
    changed_first: bool,
    cancel: &CancellationToken,
) -> Result<bool, ToolError> {
    let deadline = Instant::now() + wait;
    let mut waiting = changed_first;
    loop {
        if !terminal.running() {
            return Ok(text.is_none_or(|text| terminal.text(None).contains(text)));
        }
        let matched = !waiting && text.is_some_and(|text| terminal.text(None).contains(text));
        if matched {
            return Ok(true);
        }
        let pause = if waiting || text.is_some() {
            deadline
        } else {
            deadline.min(Instant::now() + QUIET)
        };
        tokio::select! {
            () = cancel.cancelled() => {
                return Err(ToolError::new(ErrorCode::Cancelled, "the wait was stopped; the terminal is still open"));
            }
            changed = seen.changed() => {
                if changed.is_err() {
                    return Ok(false);
                }
                waiting = false;
            }
            () = tokio::time::sleep_until(pause) => return Ok(text.is_none()),
        }
    }
}

fn key(name: &str, application: bool) -> Option<Vec<u8>> {
    let name = name.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    if let Some(letter) = name
        .strip_prefix("ctrl+")
        .or_else(|| name.strip_prefix("ctrl_"))
    {
        let [letter] = letter.as_bytes() else {
            return None;
        };
        return matches!(letter, b'a'..=b'z' | b'[' | b']' | b'\\' | b'_')
            .then(|| vec![letter.to_ascii_uppercase() & 0x1f]);
    }
    if let Some(letter) = name.strip_prefix("alt+") {
        return (letter.len() == 1).then(|| format!("\x1b{letter}").into_bytes());
    }
    let arrow = |letter: char| format!("\x1b{}{letter}", if application { 'O' } else { '[' });
    let sequence = match name.as_str() {
        "enter" | "return" => "\r".to_owned(),
        "tab" => "\t".to_owned(),
        "shift+tab" => "\x1b[Z".to_owned(),
        "escape" | "esc" => "\x1b".to_owned(),
        "space" => " ".to_owned(),
        "backspace" => "\x7f".to_owned(),
        "delete" => "\x1b[3~".to_owned(),
        "insert" => "\x1b[2~".to_owned(),
        "up" => arrow('A'),
        "down" => arrow('B'),
        "right" => arrow('C'),
        "left" => arrow('D'),
        "home" => arrow('H'),
        "end" => arrow('F'),
        "page_up" => "\x1b[5~".to_owned(),
        "page_down" => "\x1b[6~".to_owned(),
        "f1" => "\x1bOP".to_owned(),
        "f2" => "\x1bOQ".to_owned(),
        "f3" => "\x1bOR".to_owned(),
        "f4" => "\x1bOS".to_owned(),
        "f5" => "\x1b[15~".to_owned(),
        "f6" => "\x1b[17~".to_owned(),
        "f7" => "\x1b[18~".to_owned(),
        "f8" => "\x1b[19~".to_owned(),
        "f9" => "\x1b[20~".to_owned(),
        "f10" => "\x1b[21~".to_owned(),
        "f11" => "\x1b[23~".to_owned(),
        "f12" => "\x1b[24~".to_owned(),
        _ => return None,
    };
    Some(sequence.into_bytes())
}

fn typed(terminal: &Terminal, args: &Value) -> Result<Vec<u8>, ToolError> {
    let (application, bracketed) = {
        let parser = lock(&terminal.parser);
        let screen = parser.screen();
        (screen.application_cursor(), screen.bracketed_paste())
    };
    let text = args["text"].as_str().unwrap_or_default();
    if text.len() > MAX_TEXT {
        return Err(invalid("text is longer than 64 KiB; write it to a file"));
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(invalid(
            "text must not hold control characters; name them in keys",
        ));
    }
    let text = text.replace("\r\n", "\n");
    let mut bytes = if bracketed && text.contains('\n') {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace('\n', "\r").into_bytes()
    };
    for name in args["keys"].as_array().into_iter().flatten() {
        let name = name.as_str().unwrap_or_default();
        bytes.extend(
            key(name, application).ok_or_else(|| invalid(format!("there is no key {name:?}")))?,
        );
    }
    if bytes.is_empty() {
        return Err(invalid("give text, keys or both"));
    }
    Ok(bytes)
}

fn waiting(args: &Value, default: u64) -> (Duration, Option<&str>) {
    let text = args["wait_for"].as_str().filter(|text| !text.is_empty());
    let default = if text.is_some() {
        DEFAULT_MATCH_WAIT_MS
    } else {
        default
    };
    let wait = args["wait_ms"].as_u64().unwrap_or(default).min(MAX_WAIT_MS);
    (Duration::from_millis(wait), text)
}

fn missed(text: Option<&str>) -> String {
    text.map_or_else(String::new, |text| {
        format!("{text:?} did not appear on the screen in time.\n")
    })
}

pub async fn run(name: &str, context: &ToolContext<'_>, args: &Value) -> Result<String, ToolError> {
    match name {
        "terminal_open" => {
            let (id, terminal) = open(context, args)?;
            let (wait, text) = waiting(args, START_WAIT_MS);
            let changes = terminal.changes.subscribe();
            let first = *changes.borrow() == 0;
            let found = settle(&terminal, changes, wait, text, first, &context.cancel).await?;
            let note = if found { String::new() } else { missed(text) };
            Ok(format!("{note}{}", terminal.describe(&id, None)))
        }
        "terminal_send" => {
            let (id, terminal) = find(context.scope, args)?;
            if !terminal.running() {
                return Err(failed(terminal.describe(&id, None)));
            }
            let bytes = typed(&terminal, args)?;
            let changes = terminal.changes.subscribe();
            if !terminal.write(bytes) {
                return Err(failed(format!("terminal {id} no longer takes input")));
            }
            let (wait, text) = waiting(args, DEFAULT_WAIT_MS);
            let found = settle(
                &terminal,
                changes,
                wait,
                text,
                text.is_some(),
                &context.cancel,
            )
            .await?;
            let note = if found { String::new() } else { missed(text) };
            Ok(format!("{note}{}", terminal.describe(&id, None)))
        }
        "terminal_read" => {
            let (id, terminal) = find(context.scope, args)?;
            let (wait, text) = waiting(args, 0);
            let changes = terminal.changes.subscribe();
            let found = wait.is_zero()
                || settle(&terminal, changes, wait, text, false, &context.cancel).await?;
            let note = if found { String::new() } else { missed(text) };
            let lines = args["lines"]
                .as_u64()
                .and_then(|lines| usize::try_from(lines).ok())
                .map(|lines| lines.clamp(1, SCROLLBACK));
            Ok(format!("{note}{}", terminal.describe(&id, lines)))
        }
        "terminal_resize" => {
            let (id, terminal) = find(context.scope, args)?;
            let (rows, columns) = lock(&terminal.parser).screen().size();
            let rows = size(args, "rows", rows.get(), (5, 200));
            let columns = size(args, "columns", columns.get(), (20, 400));
            let resized = lock(&terminal.master).as_ref().map(|master| {
                master.resize(PtySize {
                    rows: rows.get(),
                    cols: columns.get(),
                    pixel_width: 0,
                    pixel_height: 0,
                })
            });
            match resized {
                Some(Ok(())) => {}
                Some(Err(error)) => return Err(failed(format!("resizing failed: {error}"))),
                None => return Err(failed(format!("terminal {id} is {}", terminal.state()))),
            }
            lock(&terminal.parser).set_size(rows, columns);
            Ok(format!(
                "Terminal {id} now has {columns} columns and {rows} rows."
            ))
        }
        "terminal_close" => {
            let (id, _) = find(context.scope, args)?;
            let removed = lock(terminals()).remove(&(context.scope.to_owned(), id.clone()));
            if let Some(terminal) = removed {
                tokio::task::spawn_blocking(move || terminal.close())
                    .await
                    .map_err(|error| failed(error.to_string()))?;
            }
            Ok(format!("Closed terminal {id}."))
        }
        _ => Ok(list(context.scope)),
    }
}

fn list(scope: &str) -> String {
    let mut lines: Vec<String> = lock(terminals())
        .iter()
        .filter(|((owner, _), _)| owner == scope)
        .map(|((_, id), terminal)| format!("{id}: {}, {}", terminal.title, terminal.state()))
        .collect();
    if lines.is_empty() {
        return "No terminal is open.".to_owned();
    }
    lines.sort_by_key(|line| (line.find(':'), line.clone()));
    lines.join("\n")
}

fn close_all(matches: impl Fn(&str) -> bool) {
    let closing: Vec<Shared> = {
        let mut all = lock(terminals());
        let keys: Vec<_> = all
            .keys()
            .filter(|(owner, _)| matches(owner))
            .cloned()
            .collect();
        keys.iter().filter_map(|key| all.remove(key)).collect()
    };
    let workers: Vec<_> = closing
        .into_iter()
        .map(|terminal| std::thread::spawn(move || terminal.close()))
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
}

pub fn forget(scope: &str) {
    close_all(|owner| owner == scope);
}

pub fn shutdown() {
    close_all(|_| true);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use bh_types::ErrorCode;

    use super::{MAX_PER_SCOPE, MAX_TEXT, find, forget, key, run};
    use crate::{Shell, ToolContext};

    fn context<'a>(scope: &'a str, root: &'a std::path::Path) -> ToolContext<'a> {
        ToolContext {
            session: scope,
            scope,
            root,
            shell: if cfg!(windows) {
                Shell::Cmd
            } else {
                Shell::Bash
            },
            cancel: CancellationToken::new(),
            output: None,
        }
    }

    fn id(text: &str) -> String {
        text.split_whitespace()
            .find(|word| word.starts_with("term-"))
            .unwrap()
            .to_owned()
    }

    #[test]
    fn keys_become_the_bytes_a_terminal_sends() {
        assert_eq!(key("Enter", false).unwrap(), b"\r");
        assert_eq!(key("ctrl+c", false).unwrap(), [3]);
        assert_eq!(key("up", false).unwrap(), b"\x1b[A");
        assert_eq!(key("up", true).unwrap(), b"\x1bOA");
        assert_eq!(key("alt+x", false).unwrap(), b"\x1bx");
        assert_eq!(key("page down", false).unwrap(), b"\x1b[6~");
        assert!(key("hyper", false).is_none());
    }

    #[tokio::test]
    async fn a_terminal_stays_open_between_calls_and_closes() {
        let root = tempfile::tempdir().unwrap();
        let context = context("terminal-stays", root.path());
        let opened = run("terminal_open", &context, &json!({})).await.unwrap();
        let id = id(&opened);
        assert!(opened.contains("running"), "{opened}");
        let sum = if cfg!(windows) {
            "set /a 6*7"
        } else {
            "echo $((6*7))"
        };
        let args = json!({"terminal": id, "text": sum, "keys": ["enter"], "wait_for": "42"});
        let answered = run("terminal_send", &context, &args).await.unwrap();
        assert!(answered.contains("42"), "{answered}");
        assert!(!answered.contains("did not appear"), "{answered}");
        let read = run(
            "terminal_read",
            &context,
            &json!({"terminal": id, "lines": 100}),
        )
        .await
        .unwrap();
        assert!(read.contains("42"), "{read}");
        let args = json!({"terminal": id, "columns": 90});
        let resized = run("terminal_resize", &context, &args).await.unwrap();
        assert!(resized.contains("90 columns and 30 rows"), "{resized}");
        let listed = run("terminal_list", &context, &json!({})).await.unwrap();
        assert!(listed.contains(&id), "{listed}");
        run("terminal_close", &context, &json!({"terminal": id}))
            .await
            .unwrap();
        let listed = run("terminal_list", &context, &json!({})).await.unwrap();
        assert_eq!(listed, "No terminal is open.");
        assert!(
            run("terminal_read", &context, &json!({"terminal": id}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_stopped_or_missed_wait_leaves_the_terminal_usable() {
        let root = tempfile::tempdir().unwrap();
        let context = context("terminal-waits", root.path());
        let id = id(&run("terminal_open", &context, &json!({})).await.unwrap());
        let wait = json!({"terminal": id, "wait_for": "never printed", "wait_ms": 300});
        let missed = run("terminal_read", &context, &wait).await.unwrap();
        assert!(missed.contains("did not appear"), "{missed}");
        assert!(missed.contains("running"), "{missed}");
        let stopped = ToolContext {
            cancel: CancellationToken::new(),
            ..self::context("terminal-waits", root.path())
        };
        let cancel = stopped.cancel.clone();
        let wait = json!({"terminal": id, "wait_for": "never printed", "wait_ms": 60000});
        let (outcome, ()) = tokio::join!(run("terminal_read", &stopped, &wait), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel.cancel();
        });
        assert_eq!(outcome.unwrap_err().code, ErrorCode::Cancelled);
        let args = json!({"terminal": id, "text": "echo still-here", "keys": ["enter"], "wait_for": "still-here"});
        let answered = run("terminal_send", &context, &args).await.unwrap();
        assert!(!answered.contains("did not appear"), "{answered}");
        forget("terminal-waits");
    }

    #[tokio::test]
    async fn wrong_input_is_refused_and_other_conversations_see_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mine = context("terminal-mine", root.path());
        let other = context("terminal-other", root.path());
        let id = id(&run("terminal_open", &mine, &json!({})).await.unwrap());
        let long = "x".repeat(MAX_TEXT + 1);
        for args in [
            json!({"terminal": id}),
            json!({"terminal": id, "keys": ["hyper"]}),
            json!({"terminal": id, "text": "a\u{1b}b"}),
            json!({"terminal": id, "text": long}),
            json!({"terminal": "term-0", "text": "a"}),
        ] {
            let error = run("terminal_send", &mine, &args).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::ToolInvalidInput, "{}", error.message);
        }
        for name in [
            "terminal_read",
            "terminal_send",
            "terminal_resize",
            "terminal_close",
        ] {
            let args = json!({"terminal": id, "text": "a"});
            assert!(run(name, &other, &args).await.is_err(), "{name}");
        }
        let listed = run("terminal_list", &other, &json!({})).await.unwrap();
        assert_eq!(listed, "No terminal is open.");
        forget("terminal-other");
        let listed = run("terminal_list", &mine, &json!({})).await.unwrap();
        assert!(listed.contains(&id), "{listed}");
        forget("terminal-mine");
    }

    #[tokio::test]
    async fn only_a_finished_terminal_makes_room_for_a_new_one() {
        let root = tempfile::tempdir().unwrap();
        let context = context("terminal-full", root.path());
        let args = json!({"wait_ms": 0});
        let mut ids = Vec::new();
        for _ in 0..MAX_PER_SCOPE {
            ids.push(id(&run("terminal_open", &context, &args).await.unwrap()));
        }
        let full = run("terminal_open", &context, &args).await.unwrap_err();
        assert!(full.message.contains("already open"), "{}", full.message);
        let leave = json!({"terminal": ids[0], "text": "exit", "keys": ["enter"], "wait_for": "never printed", "wait_ms": 30000});
        let left = run("terminal_send", &context, &leave).await.unwrap();
        assert!(left.contains("exited"), "{left}");
        run("terminal_open", &context, &args).await.unwrap();
        let listed = run("terminal_list", &context, &json!({})).await.unwrap();
        assert_eq!(listed.lines().count(), MAX_PER_SCOPE);
        assert!(
            !listed
                .lines()
                .any(|line| line.starts_with(&format!("{}:", ids[0])))
        );
        forget("terminal-full");
    }

    #[tokio::test]
    async fn closing_a_terminal_ends_the_program_in_it() {
        let root = tempfile::tempdir().unwrap();
        let context = context("terminal-closes", root.path());
        let command = if cfg!(windows) {
            "ping -n 600 127.0.0.1"
        } else {
            "sleep 600"
        };
        let args = json!({"command": command, "wait_ms": 1000});
        let id = id(&run("terminal_open", &context, &args).await.unwrap());
        let args = json!({"terminal": id});
        let (_, terminal) = find("terminal-closes", &args).unwrap();
        assert!(terminal.running());
        run("terminal_close", &context, &args).await.unwrap();
        let ended = async {
            while terminal.running() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), ended)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_finished_command_reports_its_code_and_long_output_can_be_read_back() {
        let root = tempfile::tempdir().unwrap();
        let context = context("terminal-ends", root.path());
        let command = if cfg!(windows) {
            "for /l %%n in (1,1,60) do @echo row-%%n\r\nexit /b 3"
        } else {
            "for n in $(seq 1 60); do echo row-$n; done; exit 3"
        };
        let args = json!({"command": command, "wait_for": "never printed", "wait_ms": 20000});
        let opened = run("terminal_open", &context, &args).await.unwrap();
        assert!(opened.contains("exited with code 3"), "{opened}");
        assert!(opened.contains("row-60"), "{opened}");
        let id = id(&opened[opened.find("Terminal").unwrap()..]);
        let args = json!({"terminal": id, "lines": 200});
        let read = run("terminal_read", &context, &args).await.unwrap();
        let rows: Vec<&str> = read
            .lines()
            .filter(|line| line.starts_with("row-"))
            .collect();
        assert_eq!(rows.len(), 60, "{read}");
        assert_eq!(rows[0], "row-1");
        let args = json!({"terminal": id, "text": "x"});
        assert!(run("terminal_send", &context, &args).await.is_err());
        forget("terminal-ends");
        let listed = run("terminal_list", &context, &json!({})).await.unwrap();
        assert_eq!(listed, "No terminal is open.");
    }
}
