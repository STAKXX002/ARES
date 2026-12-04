//! Background scan loop with injectable clock and sleeper for testing.

use std::io::Write;
use std::ops::ControlFlow;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Time source and sleep abstraction for `ares watch`.
pub trait Clock {
    fn now_secs(&self) -> u64;
    fn sleep(&mut self, duration: Duration) -> ControlFlow<()>;
}

/// Real wall-clock implementation used in production.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn sleep(&mut self, duration: Duration) -> ControlFlow<()> {
        std::thread::sleep(duration);
        ControlFlow::Continue(())
    }
}

/// Strip control characters and collapse whitespace into single spaces so cycle
/// logs stay single-line and free of terminal escapes.
pub fn sanitize_line(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Execute `step(cycle, now_secs)` repeatedly, sleeping `interval` between
/// cycles until `clock.sleep` returns `ControlFlow::Break(())`.
///
/// Failed cycles write one plain sanitized line to `err` and continue.
pub fn run_loop<C, F>(
    clock: &mut C,
    interval: Duration,
    out: &mut dyn Write,
    err: &mut dyn Write,
    mut step: F,
) where
    C: Clock,
    F: FnMut(usize, u64, &mut dyn Write) -> Result<String, String>,
{
    let mut cycle = 0usize;
    loop {
        cycle = cycle.saturating_add(1);
        let at = clock.now_secs();
        match step(cycle, at, err) {
            Ok(line) => {
                let _ = writeln!(out, "{}", sanitize_line(&line));
                let _ = out.flush();
            }
            Err(msg) => {
                let _ = writeln!(
                    err,
                    "ares: watch cycle {cycle} failed: {}",
                    sanitize_line(&msg)
                );
                let _ = err.flush();
            }
        }
        if clock.sleep(interval).is_break() {
            break;
        }
    }
}
