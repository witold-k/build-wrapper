// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Copy a complete UTF-8 payload to the desktop clipboard.
//! Based on the console-tools cptx clipboard strategy: don't capture stderr
//! from X11 clipboard owners, which can fork and retain inherited descriptors.

use std::io::{self, Write};
use std::process::{Command, Stdio};

#[cfg(not(windows))]
type ClipboardCandidate = (&'static str, &'static [&'static str]);

#[cfg(not(windows))]
fn candidates() -> Vec<ClipboardCandidate> {
    #[cfg(target_os = "macos")]
    {
        return vec![("pbcopy", &[])];
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut result = Vec::new();
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty()) {
            result.push((
                "wl-copy",
                &["--type", "text/plain;charset=utf-8"] as &[&str],
            ));
        }
        if std::env::var_os("DISPLAY").is_some_and(|s| !s.is_empty()) {
            result.push(("xclip", &["-selection", "clipboard"] as &[&str]));
            result.push(("xsel", &["--clipboard", "--input"] as &[&str]));
        }
        // When connecting remotely, display variables can be absent while the
        // clipboard backend is still available. Try all, but report failures.
        if result.is_empty() {
            result.extend([
                (
                    "wl-copy",
                    &["--type", "text/plain;charset=utf-8"] as &[&str],
                ),
                ("xclip", &["-selection", "clipboard"] as &[&str]),
                ("xsel", &["--clipboard", "--input"] as &[&str]),
            ]);
        }
        result
    }
}

fn copy_with(program: &str, args: &[&str], text: &str) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let write_result = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(text.as_bytes());
    // Drop stdin after writing: clipboard tools consume data until EOF.
    if let Err(error) = write_result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{program} exited with {status}")))
    }
}

/// Copy once, using the first successful clipboard backend.
pub fn copy(text: &str) -> Result<(), String> {
    copy_with_backend(text).map(|_| ())
}

/// Report the backend that actually accepted the payload for CLI diagnostics.
pub(crate) fn copy_with_backend(text: &str) -> Result<&'static str, String> {
    #[cfg(windows)]
    {
        let script = "[Console]::InputEncoding=[Text.UTF8Encoding]::new($false); $t=[Console]::In.ReadToEnd(); Set-Clipboard -Value $t";
        return copy_with(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", script],
            text,
        )
        .map(|_| "powershell.exe")
        .map_err(|err| format!("Windows clipboard unavailable: {err}"));
    }
    #[cfg(not(windows))]
    {
        let mut errors = Vec::new();
        for (program, args) in candidates() {
            match copy_with(program, args, text) {
                Ok(()) => return Ok(program),
                Err(err) => errors.push(format!("{program}: {err}")),
            }
        }
        Err(format!("clipboard unavailable ({})", errors.join("; ")))
    }
}
