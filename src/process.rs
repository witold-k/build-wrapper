// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::command::CommandSpec;
use crate::result::{Stage, StageResult, StageStatus};
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::Instant;

/// Controls user-visible subprocess streams, independently of internal probes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    Capture,
    CaptureErrors,
    Live,
    LiveErrors,
}

impl OutputMode {
    pub fn from_flags(json: bool, error_only: bool) -> Self {
        match (json, error_only) {
            (true, false) => Self::Capture,
            (true, true) => Self::CaptureErrors,
            (false, false) => Self::Live,
            (false, true) => Self::LiveErrors,
        }
    }
    pub fn is_live(self) -> bool {
        matches!(self, Self::Live | Self::LiveErrors)
    }
    pub fn error_only(self) -> bool {
        matches!(self, Self::LiveErrors | Self::CaptureErrors)
    }
}

fn prepare(command: &CommandSpec, cwd: &Path) -> io::Result<Command> {
    if command.program.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty executable name",
        ));
    }

    let mut process = Command::new(&command.program);
    process
        .args(&command.args)
        .envs(&command.env)
        .current_dir(cwd);
    Ok(process)
}

/// Runs a process without a shell; output() drains both pipes concurrently.
/// stdout and stderr remain separate for structured reports.
pub fn execute(command: &CommandSpec, cwd: &Path) -> io::Result<Output> {
    prepare(command, cwd)?.output()
}

/// Pass the parent's streams directly to the child. No pipes, buffering,
/// decoding, or replay in the wrapper; the child sees the original terminal
/// or redirections and controls its own output buffering.
pub fn execute_inherited(command: &CommandSpec, cwd: &Path) -> io::Result<ExitStatus> {
    prepare(command, cwd)?
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
}

/// Execute a user-facing command with the selected stream policy. Internal
/// queries must use `execute` so their machine-readable stdout is retained.
pub fn execute_with_output(
    command: &CommandSpec,
    cwd: &Path,
    mode: OutputMode,
) -> io::Result<Output> {
    let mut child = prepare(command, cwd)?;
    if mode.error_only() {
        child.stdout(Stdio::null());
    }
    if mode.is_live() {
        child.stdin(Stdio::inherit()).stderr(Stdio::inherit());
        if !mode.error_only() {
            child.stdout(Stdio::inherit());
        }
        child.status().map(|status| Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    } else {
        child.output()
    }
}

pub(crate) fn execute_stage_with_output(
    stage: Stage,
    cmd: &CommandSpec,
    cwd: &Path,
    mode: OutputMode,
) -> StageResult {
    let start = Instant::now();
    let output = execute_with_output(cmd, cwd, mode);
    let duration_ms = start.elapsed().as_millis();
    match output {
        Ok(output) => StageResult {
            stage,
            status: if output.status.success() {
                StageStatus::Succeeded
            } else {
                StageStatus::Failed
            },
            command: Some(cmd.clone()),
            exit_code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            duration_ms,
            error: None,
        },
        Err(err) => StageResult {
            stage,
            status: StageStatus::Failed,
            command: Some(cmd.clone()),
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms,
            error: Some(err.to_string()),
        },
    }
}
