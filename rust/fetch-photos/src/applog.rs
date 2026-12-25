//! Keeps the app's recent log lines in memory so the user can read and copy
//! them, and can echo them to standard error for the desktop tool.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Lines kept before the oldest are dropped, enough for a long session.
const KEPT_LINES: usize = 800;

/// The `log` facade allows one global logger, so the lines live in a static.
static LINES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

struct Recorder {
    echo: bool,
}

impl Log for Recorder {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Debug && metadata.target().starts_with("fetch_photos")
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!("{} {}", record.level(), record.args());
        if self.echo {
            eprintln!("{line}");
        }
        let mut lines = LINES.lock().unwrap_or_else(|p| p.into_inner());
        lines.push_back(line);
        while lines.len() > KEPT_LINES {
            lines.pop_front();
        }
    }

    fn flush(&self) {}
}

/// Installs the recorder as the global logger. Only the first call takes
/// effect, so every engine and test may call it.
pub fn install(echo: bool) {
    if log::set_boxed_logger(Box::new(Recorder { echo })).is_ok() {
        log::set_max_level(LevelFilter::Debug);
    }
}

/// Returns and forgets the lines logged since the last call.
pub fn take() -> Vec<String> {
    LINES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .drain(..)
        .collect()
}
