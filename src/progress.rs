// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Monotonic elapsed timestamps for wrapper-owned progress messages.
use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();
static JSON_PROGRESS: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn begin_json() {
    *JSON_PROGRESS.lock().unwrap() = Some(String::new());
}

pub(crate) fn take_json() -> String {
    JSON_PROGRESS.lock().unwrap().take().unwrap_or_default()
}

/// Start the process-wide progress clock. Repeated calls do not reset it.
/// Library users may initialize it explicitly before their first operation.
pub fn init() {
    START.get_or_init(Instant::now);
}

/// Format elapsed seconds with at least three digits and one fractional
/// digit (tenths of a second). The seconds field grows naturally past 999.
pub fn format_elapsed(elapsed: Duration) -> String {
    format!("{:03}.{}", elapsed.as_secs(), elapsed.subsec_millis() / 100)
}

/// Construct a complete progress line, including its trailing newline.
pub fn line(message: fmt::Arguments<'_>) -> String {
    let elapsed = START.get_or_init(Instant::now).elapsed();
    format!("[BLT] {} {message}\n", format_elapsed(elapsed))
}

/// Emit one wrapper progress line to stderr, preserving native stdout.
pub fn emit(message: fmt::Arguments<'_>) {
    let text = line(message);
    let mut pending = JSON_PROGRESS.lock().unwrap();
    if let Some(buffer) = pending.as_mut() {
        buffer.push_str(&text);
    } else {
        eprint!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_format_zero_pads_and_expands_seconds() {
        for (ms, expected) in [
            (0, "000.0"),
            (7, "000.0"),
            (100, "000.1"),
            (12_345, "012.3"),
            (999_999, "999.9"),
            (1_000_001, "1000.0"),
            (123_456_789, "123456.7"),
        ] {
            assert_eq!(format_elapsed(Duration::from_millis(ms)), expected);
        }
        assert_eq!(format_elapsed(Duration::from_nanos(1_999_999)), "000.0");
    }
}
