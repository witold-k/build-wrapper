// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::command::CommandSpec;
use crate::result::{Stage, StageResult, StageStatus};
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::Instant;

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

pub(crate) fn execute_stage(
    stage: Stage,
    cmd: &CommandSpec,
    cwd: &Path,
    live: bool,
) -> StageResult {
    let start = Instant::now();
    let output = if live {
        execute_inherited(cmd, cwd).map(|status| Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    } else {
        execute(cmd, cwd)
    };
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
