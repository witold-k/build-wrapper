// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::command::CommandSpec;
use crate::result::{Stage, StageResult, StageStatus};
use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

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
        .current_dir(command.cwd.as_ref().map(|path| cwd.join(path)).unwrap_or_else(|| cwd.to_path_buf()));
    Ok(process)
}

/// On Linux another process can briefly hold an executable open for writing
/// (for example during installation or while parallel tests create scripts).
/// ETXTBSY at spawn means the command never started. Retry only this error
/// for at most about one second; never retry a running or failed command.
fn spawn_with_retry(command: &mut Command) -> io::Result<Child> {
    for attempt in 0..50 {
        match command.spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempt < 49 => {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
    unreachable!("bounded process launch retry")
}

/// Runs a process without a shell; wait_with_output drains both pipes
/// concurrently. stdout and stderr remain separate for structured reports.
pub fn execute(command: &CommandSpec, cwd: &Path) -> io::Result<Output> {
    execute_with_output(command, cwd, OutputMode::Capture)
}

/// Pass the parent's streams directly to the child. No pipes, buffering,
/// decoding, or replay in the wrapper; the child sees the original terminal
/// or redirections and controls its own output buffering.
pub fn execute_inherited(command: &CommandSpec, cwd: &Path) -> io::Result<ExitStatus> {
    let mut child = prepare(command, cwd)?;
    child
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    spawn_with_retry(&mut child)?.wait()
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
        let status = spawn_with_retry(&mut child)?.wait()?;
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    } else {
        child.stdin(Stdio::null()).stderr(Stdio::piped());
        if !mode.error_only() {
            child.stdout(Stdio::piped());
        }
        spawn_with_retry(&mut child)?.wait_with_output()
    }
}

pub(crate) fn execute_stage_with_output(
    stage: Stage,
    cmd: &CommandSpec,
    cwd: &Path,
    mode: OutputMode,
) -> StageResult {
    let start = Instant::now();
    // Only the execution copy gets the compiler's JSON option. The planned
    // commands and validation fingerprint are unchanged.
    let json_command = if mode.is_live() {
        None
    } else {
        crate::diagnostics::cargo::json_command(cmd)
    };
    let effective = json_command.as_ref().unwrap_or(cmd);
    let command_cwd = effective.cwd.as_ref().map(|path| cwd.join(path)).unwrap_or_else(|| cwd.to_path_buf());
    let cpp_capture = !mode.is_live() && crate::diagnostics::cpp::captures(stage);
    let capture_mode = if json_command.is_some() || cpp_capture {
        OutputMode::Capture
    } else {
        mode
    };
    let output = execute_with_output(effective, cwd, capture_mode);
    let duration_ms = start.elapsed().as_millis();
    match output {
        Ok(output) => StageResult {
            stage,
            status: if output.status.success() {
                StageStatus::Succeeded
            } else {
                StageStatus::Failed
            },
            command: Some(effective.clone()),
            exit_code: output.status.code(),
            diagnostics: {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let mut diagnostics = if json_command.is_some() {
                    crate::diagnostics::cargo::parse(effective, &stdout, &command_cwd, stage)
                } else {
                    Vec::new()
                };
                if cpp_capture {
                    diagnostics.extend(crate::diagnostics::cargo::compiler_panics(&command_cwd, stage, &stdout, &stderr));
                    diagnostics.extend(crate::diagnostics::cpp::parse(effective, &command_cwd, stage, &stdout, &stderr));
                    diagnostics.extend(crate::diagnostics::java::parse(effective, &command_cwd, stage, &stdout, &stderr));
                }
                diagnostics
            },
            stdout: if mode.error_only() {
                String::new()
            } else {
                String::from_utf8_lossy(&output.stdout).into_owned()
            },
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            duration_ms,
            error: None,
        },
        Err(err) => StageResult {
            stage,
            status: StageStatus::Failed,
            command: Some(effective.clone()),
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            diagnostics: Vec::new(),
            duration_ms,
            error: Some(err.to_string()),
        },
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn retries_busy_launches_without_repeating_executed_commands() {
        let root =
            std::env::temp_dir().join(format!("build-wrapper-busy-process-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let executable = root.join("tool");
        fs::write(&executable, "#!/bin/sh\necho ran >> calls\nexit 7\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let command = CommandSpec::new(executable.to_str().unwrap());

        for mode in [
            OutputMode::Capture,
            OutputMode::CaptureErrors,
            OutputMode::Live,
            OutputMode::LiveErrors,
        ] {
            // A writable descriptor prevents Linux from executing this file.
            // Verify the actual OS error before releasing it in a worker.
            let file = fs::OpenOptions::new()
                .write(true)
                .open(&executable)
                .unwrap();
            let error = Command::new(&executable)
                .current_dir(&root)
                .spawn()
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ExecutableFileBusy);
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                drop(file);
            });
            let output = execute_with_output(&command, &root, mode).unwrap();
            releaser.join().unwrap();
            assert_eq!(output.status.code(), Some(7));
        }
        assert_eq!(
            fs::read_to_string(root.join("calls")).unwrap(),
            "ran\n".repeat(4)
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
