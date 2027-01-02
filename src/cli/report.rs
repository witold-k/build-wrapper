// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::progress;
use crate::{BuildSystem, ExecutionEnvironment, RunReport, StageStatus};
use std::path::Path;

// Defer the single structured document until the CLI knows the final status
// (including clipboard errors). No progress text is emitted separately.
thread_local! {
    static REPORT: std::cell::RefCell<Option<serde_json::Value>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn set_report(value: &impl serde::Serialize) -> Result<(), String> {
    let value = serde_json::to_value(value).map_err(|err| err.to_string())?;
    REPORT.with(|report| *report.borrow_mut() = Some(value));
    Ok(())
}

pub(super) fn take_report() -> Option<serde_json::Value> {
    REPORT.with(|report| report.take())
}

pub(super) fn finish(report: &RunReport, structured: bool) -> Result<bool, String> {
    if structured {
        set_report(report)?;
    }
    Ok(report.succeeded())
}

pub(super) fn print_build_system(system: Option<BuildSystem>, environment: &ExecutionEnvironment) {
    match system {
        Some(system) => progress::emit(format_args!(
            "Build system: {system:?}, Environment: {environment}"
        )),
        None => progress::emit(format_args!(
            "Build system: Custom, Environment: {environment}"
        )),
    }
}

pub(super) fn print_stage_result(result: &crate::StageResult, project: &Path) {
    if result.status == StageStatus::UpToDate {
        progress::emit(format_args!("{:?}: Up to date", result.stage));
    } else {
        progress::emit(format_args!("{:?}: {:?}", result.stage, result.status));
    }
    if let Some(err) = &result.error {
        eprintln!("process error: {err}");
    }
    if result.status == StageStatus::Failed {
        if let Some(command) = &result.command {
            eprintln!("command: {:?} {:?}", command.program, command.args);
            eprintln!("working directory: {}", project.display());
        }
        eprintln!("failed: {:?} (exit {:?})", result.stage, result.exit_code);
    }
}
