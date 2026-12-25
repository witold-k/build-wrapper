// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(all(unix, not(target_os = "macos")))]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    dir: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "build-wrapper-clipboard-{}-{n}",
            std::process::id()
        ));
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        Self { dir, bin }
    }

    fn executable(&self, name: &str, body: &str) {
        let path = self.bin.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
        command
            .current_dir(&self.dir)
            .env_clear()
            .env("PATH", &self.bin)
            .env("MUX_ARGS", self.dir.join("mux-args"))
            .env("PANE_TEXT", "compile: föö\nsecond line\n")
            .env("CLIP_FILE", self.dir.join("clipboard"))
            .env("CLIP_BACKEND", self.dir.join("clipboard-backend"))
            .env("CLIP_ARGS", self.dir.join("clipboard-args"));
        command
    }

    fn copied(&self) -> String {
        fs::read_to_string(self.dir.join("clipboard")).unwrap()
    }

    fn args(&self) -> String {
        fs::read_to_string(self.dir.join("mux-args")).unwrap()
    }

    fn backend(&self) -> String {
        let value = fs::read_to_string(self.dir.join("clipboard-backend")).unwrap();
        Path::new(&value)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const CAPTURE: &str = r#"printf '%s\n' "$@" > "$MUX_ARGS"
printf '%s' "$PANE_TEXT""#;

const CLIPBOARD: &str = r#"printf '%s' "$0" > "$CLIP_BACKEND"
printf '%s\n' "$@" > "$CLIP_ARGS"
/bin/cat > "$CLIP_FILE""#;

#[test]
fn captures_each_multiplexer_and_copies_full_payload_on_wayland() {
    type CaptureCase = (
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
    );
    let cases: [CaptureCase; 4] = [
        (
            "tmux",
            &[("TMUX", "/tmp/tmux-7/default,4,0"), ("TMUX_PANE", "%12")],
            "capture-pane\n-p\n-S\n-\n-t\n%12\n",
        ),
        (
            "zellij",
            &[("TMUX", "socket"), ("ZELLIJ", "0")],
            "action\ndump-screen\n--full\n",
        ),
        (
            "rmux",
            &[("RMUX_SESSION", "work")],
            "capture-pane\n-p\n-S\n-\n",
        ),
        (
            "psmux",
            &[("TMUX", "socket"), ("PSMUX_SESSION", "work")],
            "capture-pane\n-p\n-S\n-\n",
        ),
    ];
    for (mux, envs, expected_args) in cases {
        let f = Fixture::new();
        f.executable(mux, CAPTURE);
        f.executable("wl-copy", CLIPBOARD);
        let mut command = f.cli();
        command.args(["--cb"]).env("WAYLAND_DISPLAY", "wayland-0");
        for &(key, value) in envs {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{mux}: {:?}", output.stderr);
        assert!(output.stdout.is_empty(), "{mux}: {:?}", output.stdout);
        assert!(output.stderr.is_empty(), "{mux}: {:?}", output.stderr);
        assert_eq!(f.args(), expected_args, "{mux}");
        assert_eq!(f.copied(), "compile: föö\nsecond line\n", "{mux}");
        assert_eq!(f.backend(), "wl-copy", "{mux}");
    }
}

#[test]
fn explicit_mux_override_handles_ambiguous_tmux_compatible_sessions() {
    let f = Fixture::new();
    f.executable("rmux", CAPTURE);
    f.executable("wl-copy", CLIPBOARD);
    let output = f
        .cli()
        .args(["--cb", "--mux-system", "rmux"])
        .env("TMUX", "ambiguous-socket")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(f.args(), "capture-pane\n-p\n-S\n-\n");
    assert_eq!(f.copied(), "compile: föö\nsecond line\n");
}

#[test]
fn wayland_failure_falls_back_to_xclip_when_x_display_exists() {
    let f = Fixture::new();
    f.executable("tmux", CAPTURE);
    f.executable("wl-copy", "exit 5");
    f.executable("xclip", CLIPBOARD);
    let output = f
        .cli()
        .arg("--cb")
        .env("TMUX", "socket")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .env("DISPLAY", ":10")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(f.backend(), "xclip");
    assert_eq!(f.copied(), "compile: föö\nsecond line\n");
    assert_eq!(
        fs::read_to_string(f.dir.join("clipboard-args")).unwrap(),
        "-selection\nclipboard\n"
    );
}

#[test]
fn xclip_failure_falls_back_to_xsel() {
    let f = Fixture::new();
    f.executable("tmux", CAPTURE);
    f.executable("xclip", "exit 9");
    f.executable("xsel", CLIPBOARD);
    let output = f
        .cli()
        .arg("--cb")
        .env("TMUX", "socket")
        .env("DISPLAY", ":0")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(f.backend(), "xsel");
    assert_eq!(
        fs::read_to_string(f.dir.join("clipboard-args")).unwrap(),
        "--clipboard\n--input\n"
    );
}

#[test]
fn missing_backend_or_failed_capture_does_not_report_success() {
    let f = Fixture::new();
    f.executable("tmux", CAPTURE);
    let output = f
        .cli()
        .arg("--cb")
        .env("TMUX", "socket")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("wl-copy"));
    assert!(!f.dir.join("clipboard").exists());

    let broken = Fixture::new();
    broken.executable("tmux", "printf 'failed' >&2; exit 17");
    broken.executable("wl-copy", CLIPBOARD);
    let output = broken
        .cli()
        .arg("--cb")
        .env("TMUX", "socket")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("failed"));
    assert!(!broken.dir.join("clipboard").exists());
}

#[test]
fn invalid_utf8_is_rejected_without_touching_clipboard() {
    let f = Fixture::new();
    f.executable("tmux", "printf '\\377'");
    f.executable("wl-copy", CLIPBOARD);
    let output = f
        .cli()
        .arg("--cb")
        .env("TMUX", "socket")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("non-UTF-8"));
    assert!(!f.dir.join("clipboard").exists());
}

#[test]
fn cb_alone_does_not_run_build_and_requires_mux_selection_correctly() {
    let f = Fixture::new();
    f.executable("tmux", CAPTURE);
    f.executable("wl-copy", CLIPBOARD);
    f.executable("cargo", "printf 'should not execute' >&2; exit 22");
    let output = f.cli().args(["--mux-system", "tmux"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires --cb"));

    let output = f.cli().arg("--cb").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no active multiplexer"));

    let output = f
        .cli()
        .arg("--cb")
        .env("TMUX", "socket")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(f.copied(), "compile: föö\nsecond line\n");
}

#[test]
fn cb_runs_after_build_even_on_failure_and_preserves_json() {
    for exit in [0, 17] {
        let f = Fixture::new();
        f.executable("make", &format!("printf done > build-marker; exit {exit}"));
        f.executable(
            "tmux",
            "if [ ! -f build-marker ]; then exit 99; fi\nprintf '%s' \"$PANE_TEXT\"",
        );
        f.executable("wl-copy", CLIPBOARD);
        fs::write(f.dir.join("Makefile"), "").unwrap();
        let output = f
            .cli()
            .args([
                "--cb",
                "--system",
                "make",
                "--json",
                "--environment",
                "native",
            ])
            .env("TMUX", "socket")
            .env("WAYLAND_DISPLAY", "wayland-0")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(if exit == 0 { 0 } else { 1 }));
        assert!(serde_json::from_slice::<serde_json::Value>(&output.stdout).is_ok());
        assert_eq!(f.copied(), "compile: föö\nsecond line\n");
    }
}
