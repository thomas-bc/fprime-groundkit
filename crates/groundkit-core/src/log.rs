//! The log of `fprime-gk run`, written to standard error by a thread of its own: a write to a pipe nobody
//! reads, or to a terminal stopped with Ctrl-S, waits, and must hold neither the runtime nor the stop.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Lines that wait for the reader; the next ones are dropped and counted.
const WAITING: usize = 10_000;

/// The name of the counter of dropped lines in the status.
pub(crate) const DROPPED: &str = "log_lines_dropped";

static LOG: OnceLock<&Log> = OnceLock::new();

#[derive(Default)]
struct Log {
    lines: Mutex<Lines>,
    changed: Condvar,
}

#[derive(Default)]
struct Lines {
    waiting: VecDeque<String>,
    writing: bool,
    /// Lines dropped since the log last said so.
    unsaid: u64,
    dropped: u64,
}

impl Lines {
    fn add(&mut self, line: String) {
        if self.waiting.len() >= WAITING {
            self.unsaid += 1;
            self.dropped += 1;
            return;
        }
        // Said where the lines are missing: before the first one kept after them.
        let said = self.said();
        self.waiting.extend(said);
        self.waiting.push_back(line);
    }

    fn said(&mut self) -> Option<String> {
        let dropped = std::mem::take(&mut self.unsaid);
        (dropped > 0).then(|| format!("warning: {dropped} log lines were dropped here: standard error was not read\n"))
    }

    fn next(&mut self) -> Option<String> {
        self.waiting.pop_front().or_else(|| self.said())
    }
}

impl Log {
    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_to(&self, mut out: impl Write) {
        let mut lines = self.lines();
        loop {
            let Some(line) = lines.next() else {
                lines.writing = false;
                self.changed.notify_all();
                lines = self.changed.wait(lines).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            lines.writing = true;
            drop(lines);
            // A line that cannot be written (the terminal is gone, the disk is full) is dropped (LNK-17).
            let written = out.write_all(line.as_bytes());
            lines = self.lines();
            lines.dropped += u64::from(written.is_err());
        }
    }
}

/// From now on `log_line` leaves its lines to a thread that writes them to `out`. Once per process.
pub fn start_log(out: impl Write + Send + 'static) -> std::io::Result<()> {
    let log: &'static Log = Box::leak(Box::default());
    std::thread::Builder::new().name("log".into()).spawn(move || log.write_to(out))?;
    let _ = LOG.set(log);
    Ok(())
}

/// Write `line`, which ends with its line end, to the log, or to standard error when none was started.
/// It never fails, and with a log it never waits.
pub fn log_line(line: String) {
    match LOG.get() {
        Some(log) => {
            log.lines().add(line);
            log.changed.notify_all();
        }
        None => drop(std::io::stderr().write_all(line.as_bytes())),
    }
}

/// Give the reader at most `limit` to take the lines that wait; for the end of the process.
pub fn finish_log(limit: Duration) {
    let Some(log) = LOG.get() else { return };
    let waits = |lines: &mut Lines| lines.writing || !lines.waiting.is_empty() || lines.unsaid > 0;
    drop(log.changed.wait_timeout_while(log.lines(), limit, waits));
}

/// Log lines that were not written.
pub(crate) fn dropped() -> u64 {
    LOG.get().map_or(0, |log| log.lines().dropped)
}
