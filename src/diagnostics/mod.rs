// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Structured compiler diagnostics, independent of the build backend.
//! Collected from the regular build output; never launches a compiler.

mod cargo;
mod cpp;
mod java;
mod text;
mod enrichment;
mod model;

pub use model::{
    DependencyScope, Diagnostic, DiagnosticDependencies, DiagnosticFrame, DiagnosticFrameKind, DiagnosticLanguage, DiagnosticLocation,
    DiagnosticNote, DiagnosticSymbol,
};

use crate::{CommandSpec, Stage, process::OutputMode};
use std::{borrow::Cow, path::Path};

/// The only execution-copy adjustment and stream policy for diagnostics.
pub(crate) struct CapturePlan<'a> {
    pub(crate) command: Cow<'a, CommandSpec>,
    pub(crate) mode: OutputMode,
    cargo_json: bool,
    text: bool,
}

pub(crate) fn prepare_capture(stage: Stage, command: &CommandSpec, mode: OutputMode) -> CapturePlan<'_> {
    let json_command = if mode.is_live() { None } else { cargo::json_command(command) };
    let cargo_json = json_command.is_some();
    let text = !mode.is_live() && matches!(stage, Stage::RecipeExport | Stage::Prepare | Stage::Setup | Stage::Build | Stage::Lint | Stage::Test | Stage::Install);
    CapturePlan {
        command: json_command.map_or(Cow::Borrowed(command), Cow::Owned),
        mode: if cargo_json || text { OutputMode::Capture } else { mode },
        cargo_json,
        text,
    }
}

impl CapturePlan<'_> {
    pub(crate) fn collect(&self, cwd: &Path, stage: Stage, stdout: &str, stderr: &str) -> Vec<Diagnostic> {
        if !self.cargo_json && !self.text { return Vec::new(); }
        let cwd = self.command.cwd.as_ref().map(|path| cwd.join(path)).unwrap_or_else(|| cwd.to_path_buf());
        let inventories = enrichment::Inventories::new(&cwd, &self.command.args, stdout, stderr);
        let mut diagnostics = if self.cargo_json {
            cargo::parse(&inventories, stdout, &cwd, stage)
        } else {
            Vec::new()
        };
        if self.text {
            diagnostics.extend(cargo::compiler_panics(&cwd, stage, stdout, stderr));
            diagnostics.extend(cpp::parse(&self.command, &inventories, stage, stdout, stderr));
            diagnostics.extend(java::parse(&inventories, stage, stdout, stderr));
        }
        diagnostics
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_policy_preserves_live_and_error_only_contract() {
        let command = CommandSpec::new("cargo").args(["check"]);
        for mode in [OutputMode::Live, OutputMode::LiveErrors] {
            let plan = prepare_capture(Stage::Build, &command, mode);
            assert_eq!(plan.command.as_ref(), &command);
            assert_eq!(plan.mode, mode);
            assert!(plan.collect(Path::new("."), Stage::Build, "file.cpp:1:2: error: bad", "").is_empty());
        }
        let plan = prepare_capture(Stage::Build, &command, OutputMode::CaptureErrors);
        assert_eq!(plan.mode, OutputMode::Capture);
        assert_eq!(plan.command.args, ["check", "--message-format=json"]);
        assert_eq!(command.args, ["check"]);
        let command = CommandSpec::new("make");
        let plan = prepare_capture(Stage::Build, &command, OutputMode::CaptureErrors);
        assert_eq!(plan.mode, OutputMode::Capture);
        assert_eq!(plan.command.as_ref(), &command);
        assert_eq!(plan.collect(Path::new("."), Stage::Build, "file.cpp:1:2: error: bad", "").len(), 1);
    }
}
