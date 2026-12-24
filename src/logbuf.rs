//! Logging to stdout plus an in-memory ring buffer of recent lines, which the
//! owner-only `!logs` command reads.

use std::collections::VecDeque;
use std::io::{self, IsTerminal};
use std::sync::{LazyLock, Mutex};

use tracing_subscriber::{EnvFilter, fmt, prelude::*};

const CAPACITY: usize = 1000;

static LINES: LazyLock<Mutex<VecDeque<String>>> =
    LazyLock::new(|| Mutex::new(VecDeque::with_capacity(CAPACITY)));

pub fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        // usvg warns about every name that needs a font other than Inter.
        .unwrap_or_else(|_| {
            EnvFilter::new("info,serenity=warn,poise=warn,sqlx=warn,tracing=warn,usvg=error")
        });
    tracing_subscriber::registry()
        .with(filter)
        // Colour only on a terminal; Railway shows raw escape codes otherwise.
        .with(fmt::layer().with_ansi(io::stdout().is_terminal()))
        .with(fmt::layer().with_ansi(false).with_writer(|| RingWriter))
        .with(crate::alerts::AlertLayer)
        .init();
}

/// The last `n` log lines, oldest first.
pub fn tail(n: usize) -> Vec<String> {
    let lines = LINES.lock().unwrap();
    lines
        .iter()
        .skip(lines.len().saturating_sub(n))
        .cloned()
        .collect()
}

struct RingWriter;

impl io::Write for RingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let mut lines = LINES.lock().unwrap();
        for line in text.lines().filter(|l| !l.is_empty()) {
            if lines.len() == CAPACITY {
                lines.pop_front();
            }
            lines.push_back(line.to_string());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
