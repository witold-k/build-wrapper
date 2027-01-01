// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Explicit destructive source cleanup. Never invoked by normal builds or
//! ordinary clean. All Git operations use the host executable.
use crate::process::OutputMode;
use crate::{CommandSpec, Stage, StageResult, StageStatus, process};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub fn repository_root(project: &Path) -> Result<PathBuf, String> {
    let command = CommandSpec::new("git").args(["rev-parse", "--show-toplevel"]);
    let output = process::execute(&command, project)
        .map_err(|err| format!("cannot determine Git repository root: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "--mrproper requires a Git working copy: {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        ));
    }
    let root = String::from_utf8(output.stdout).map_err(|_| "Git repository root is not UTF-8")?;
    PathBuf::from(root.trim_end_matches(['\r', '\n']))
        .canonicalize()
        .map_err(|err| format!("cannot resolve Git repository root: {err}"))
}

/// Discard all working-tree changes and ignored/untracked files (including
/// initialized submodules), then restore the recorded submodule revisions.
/// Deliberately uses one force flag for git clean: unrelated nested Git
/// repositories are not deleted.
pub fn mrproper(root: &Path, live: bool) -> StageResult {
    mrproper_with_output(root, OutputMode::from_flags(!live, false))
}
pub fn mrproper_with_output(root: &Path, mode: OutputMode) -> StageResult {
    crate::cli::progress::init();
    let start = Instant::now();
    let mut result = StageResult {
        stage: Stage::Mrproper,
        status: StageStatus::Succeeded,
        command: None,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        diagnostics: Vec::new(),
        duration_ms: 0,
        error: None,
    };
    let message = crate::cli::progress::line(format_args!(
        "Destructive source cleanup: {}",
        root.display()
    ));
    if mode.is_live() {
        eprint!("{message}");
    }
    result.stderr.push_str(&message);
    // Reset each initialized submodule as well as the root. Git's native
    // foreach accepts constant commands; no project path or user arguments
    // are interpolated into a shell command.
    let commands: &[&[&str]] = &[
        &["reset", "--hard", "HEAD"],
        &["clean", "-xdf"],
        &[
            "submodule",
            "foreach",
            "--recursive",
            "git",
            "reset",
            "--hard",
            "HEAD",
        ],
        &[
            "submodule",
            "foreach",
            "--recursive",
            "git",
            "clean",
            "-xdf",
        ],
        &["submodule", "deinit", "-f", "--all"],
        &["clean", "-xdf"],
        &[
            "submodule",
            "update",
            "--init",
            "--recursive",
            "--checkout",
            "--force",
        ],
    ];
    for args in commands {
        let command = CommandSpec::new("git").args(args.iter().copied());
        let next = process::execute_stage_with_output(Stage::Mrproper, &command, root, mode);
        result.command = next.command;
        result.exit_code = next.exit_code;
        result.stdout.push_str(&next.stdout);
        result.stderr.push_str(&next.stderr);
        if next.status != StageStatus::Succeeded {
            result.status = StageStatus::Failed;
            result.error = next
                .error
                .or_else(|| Some(format!("git {args:?} failed (exit {:?})", next.exit_code)));
            break;
        }
    }
    result.duration_ms = start.elapsed().as_millis();
    result
}
