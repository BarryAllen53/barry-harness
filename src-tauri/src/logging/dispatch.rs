use std::{
    collections::HashMap,
    io::{self, Write},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use tracing_subscriber::fmt::MakeWriter;

use super::{Rotating, redact};

const MAX_BYTES: usize = 16 * 1024;
const WINDOW: Duration = Duration::from_secs(30);
static QUEUE: OnceLock<SyncSender<Command>> = OnceLock::new();
static SKIPPED: AtomicU64 = AtomicU64::new(0);

enum Command {
    Line(String),
    Configure,
    Flush(SyncSender<()>),
    Stop,
}

pub struct Guard(Option<JoinHandle<()>>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            if let Some(queue) = QUEUE.get() {
                let _ = queue.send(Command::Stop);
            }
            if handle.join().is_err() {
                fallback("The log writer stopped unexpectedly.\n");
            }
        }
    }
}

fn fallback(text: &str) {
    let _ = io::stderr().write_all(text.as_bytes());
}

pub(super) fn start() -> Guard {
    let (sender, receiver) = mpsc::sync_channel(512);
    match thread::Builder::new()
        .name("log-writer".into())
        .spawn(move || {
            let file = super::log_directory().and_then(Rotating::live);
            match file {
                Ok(mut log) => run(&receiver, &mut log),
                Err(error) => {
                    fallback(&format!("Cannot open the log file: {error}\n"));
                    while let Ok(command) = receiver.recv() {
                        match command {
                            Command::Line(line) => fallback(&redact(&line)),
                            Command::Stop => break,
                            Command::Configure => {}
                            Command::Flush(done) => {
                                let _ = done.send(());
                            }
                        }
                    }
                }
            }
        }) {
        Ok(handle) => {
            let _ = QUEUE.set(sender);
            Guard(Some(handle))
        }
        Err(error) => {
            fallback(&format!("Cannot start the log writer: {error}\n"));
            Guard(None)
        }
    }
}

pub(super) fn flush_on_panic() {
    if thread::current().name() == Some("log-writer") {
        return;
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    if QUEUE
        .get()
        .is_some_and(|queue| queue.try_send(Command::Flush(sender)).is_ok())
    {
        let _ = receiver.recv_timeout(Duration::from_secs(1));
    }
}

pub(super) fn configure() {
    if let Some(queue) = QUEUE.get() {
        let _ = queue.send(Command::Configure);
    }
}

pub(super) struct Writer;
pub(super) struct Record {
    line: Vec<u8>,
    critical: bool,
}

impl<'a> MakeWriter<'a> for Writer {
    type Writer = Record;

    fn make_writer(&'a self) -> Record {
        Record {
            line: Vec::new(),
            critical: false,
        }
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Record {
        Record {
            critical: *meta.level() <= tracing::Level::WARN,
            line: Vec::new(),
        }
    }
}

impl Write for Record {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let len = bytes.len().min(MAX_BYTES - self.line.len());
        self.line.extend_from_slice(&bytes[..len]);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        if self.line.is_empty() {
            return;
        }
        let mut line = String::from_utf8_lossy(&self.line).into_owned();
        if !line.ends_with('\n') {
            line.push_str(" [truncated]\n");
        }
        let Some(queue) = QUEUE.get() else {
            fallback(&redact(&line));
            return;
        };
        if self.critical && thread::current().name() != Some("log-writer") {
            if let Err(mpsc::SendError(Command::Line(line))) = queue.send(Command::Line(line)) {
                fallback(&redact(&line));
            }
            return;
        }
        match queue.try_send(Command::Line(line)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) if !self.critical => {
                SKIPPED.fetch_add(1, Ordering::Relaxed);
            }
            Err(error) => {
                if let TrySendError::Full(Command::Line(line))
                | TrySendError::Disconnected(Command::Line(line)) = error
                {
                    fallback(&redact(&line));
                }
            }
        }
    }
}

fn persist(log: &mut Rotating, line: &str) {
    if let Err(error) = log.write_all(line.as_bytes()) {
        fallback(&format!("Log write failed: {error}\n{line}"));
    }
}

#[derive(Default)]
struct Repeats(HashMap<String, (String, u64)>);

impl Repeats {
    fn record(&mut self, log: &mut Rotating, raw: &str) {
        let line = redact(raw);
        if let Some((time, body)) = line.split_once(' ')
            && body.trim_start().starts_with("WARN ")
        {
            if let Some((last, count)) = self.0.get_mut(body) {
                time.clone_into(last);
                *count += 1;
                return;
            }
            if self.0.len() < 128 {
                self.0.insert(body.to_owned(), (time.to_owned(), 0));
            }
        }
        persist(log, &line);
    }

    fn finish(&mut self, log: &mut Rotating) {
        for (body, (time, count)) in self.0.drain() {
            if count > 0 {
                persist(
                    log,
                    &format!("{time} {} repeated={count}\n", body.trim_end()),
                );
            }
        }
        let skipped = SKIPPED.swap(0, Ordering::Relaxed);
        if skipped > 0 {
            persist(
                log,
                &format!("Skipped {skipped} low-priority records while the log queue was full.\n"),
            );
        }
    }
}

fn run(receiver: &Receiver<Command>, log: &mut Rotating) {
    let mut repeats = Repeats::default();
    let mut window = Instant::now();
    loop {
        match receiver.recv_timeout(WINDOW.saturating_sub(window.elapsed())) {
            Ok(Command::Line(line)) => repeats.record(log, &line),
            Ok(Command::Flush(done)) => {
                repeats.finish(log);
                if let Err(error) = log.flush() {
                    fallback(&format!("Cannot flush crash details: {error}\n"));
                }
                let _ = done.send(());
            }
            Ok(Command::Configure) => {
                if let Err(error) = log.configure() {
                    fallback(&format!("Cannot update log retention: {error}\n"));
                }
            }
            Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if window.elapsed() >= WINDOW {
            repeats.finish(log);
            window = Instant::now();
        }
    }
    repeats.finish(log);
    if let Err(error) = log.flush() {
        fallback(&format!("Cannot flush the log file: {error}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, Rotating, mpsc, run};

    #[test]
    fn shutdown_drains_records_masks_credentials_and_groups_only_identical_warnings() {
        let directory = super::super::tests::scratch("queue");
        let mut log = Rotating::open(directory.clone(), 8192, 2).unwrap();
        let (sender, receiver) = mpsc::sync_channel(10);
        for (index, level) in ["WARN", "INFO", "WARN", "ERROR", "WARN", "ERROR"]
            .iter()
            .enumerate()
        {
            let line =
                format!("2026-12-20T00:00:0{index}Z  {level} source: password=private-value\n");
            sender.send(Command::Line(line)).unwrap();
        }
        sender.send(Command::Stop).unwrap();
        run(&receiver, &mut log);
        drop(log);
        let text = std::fs::read_to_string(directory.join("barry.log")).unwrap();
        assert!(!text.contains("private-value"));
        assert_eq!(text.matches("WARN").count(), 2);
        assert_eq!(text.matches("ERROR").count(), 2);
        assert!(text.contains("repeated=2"));
        assert!(text.contains("INFO"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
