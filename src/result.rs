// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::command::CommandSpec;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Update,
    Latest,
    Clean,
    Mrproper,
    ProfileCheck,
    ProfileDetect,
    RecipeExport,
    Prepare,
    Setup,
    Build,
    Lint,
    Test,
    Install,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageStatus {
    /// No command was configured or its optional target is absent.
    Skipped,
    /// A prior stage failed, so this stage was not attempted.
    NotRun,
    Succeeded,
    /// A matching persistent validation receipt proves the stage is current.
    UpToDate,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StageResult {
    pub stage: Stage,
    pub status: StageStatus,
    pub command: Option<CommandSpec>,
    /// None for spawn failures, skipped stages, and signal termination.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Compiler diagnostics from this execution, not persisted in validation receipts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<crate::diagnostics::Diagnostic>,
    pub duration_ms: u128,
    /// Failure to resolve a conditional command, start or wait for the process.
    pub error: Option<String>,
}

impl StageResult {
    pub(crate) fn empty(stage: Stage, status: StageStatus) -> Self {
        Self {
            stage,
            status,
            command: None,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            diagnostics: Vec::new(),
            duration_ms: 0,
            error: None,
        }
    }

    pub fn succeeded(&self) -> bool {
        matches!(
            self.status,
            StageStatus::Succeeded | StageStatus::Skipped | StageStatus::UpToDate
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunReport {
    pub stages: Vec<StageResult>,
}

impl RunReport {
    pub fn succeeded(&self) -> bool {
        !self.stages.is_empty() && self.stages.iter().all(StageResult::succeeded)
    }

    pub fn first_failure(&self) -> Option<&StageResult> {
        self.stages.iter().find(|s| s.status == StageStatus::Failed)
    }
}
