// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Structured compiler diagnostics, independent of the build backend.
//! Collected from the regular build output; never launches a compiler.

mod cargo_capture;
mod model;

pub use model::{
    DependencyScope, Diagnostic, DiagnosticDependencies, DiagnosticFrame, DiagnosticFrameKind,
    DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol,
};

use crate::{CommandSpec, Stage, process::OutputMode};
use std::{borrow::Cow, path::Path};
use symbol_to_source_resolver::diagnostics::{self as resolver, DiagnosticInput, ParseOptions};

/// The only execution-copy adjustment and stream policy for diagnostics.
pub(crate) struct CapturePlan<'a> {
    pub(crate) command: Cow<'a, CommandSpec>,
    pub(crate) mode: OutputMode,
    cargo_json: bool,
    text: bool,
}

pub(crate) fn prepare_capture(
    stage: Stage,
    command: &CommandSpec,
    mode: OutputMode,
) -> CapturePlan<'_> {
    let json_command = if mode.is_live() {
        None
    } else {
        cargo_capture::json_command(command)
    };
    let cargo_json = json_command.is_some();
    let text = !mode.is_live()
        && matches!(
            stage,
            Stage::RecipeExport
                | Stage::Prepare
                | Stage::Setup
                | Stage::Build
                | Stage::Lint
                | Stage::Test
                | Stage::Install
        );
    CapturePlan {
        command: json_command.map_or(Cow::Borrowed(command), Cow::Owned),
        mode: if cargo_json || text {
            OutputMode::Capture
        } else {
            mode
        },
        cargo_json,
        text,
    }
}

impl CapturePlan<'_> {
    pub(crate) fn collect(
        &self,
        cwd: &Path,
        stage: Stage,
        stdout: &str,
        stderr: &str,
    ) -> Vec<Diagnostic> {
        if !self.cargo_json && !self.text {
            return Vec::new();
        }
        let cwd = self
            .command
            .cwd
            .as_ref()
            .map(|path| cwd.join(path))
            .unwrap_or_else(|| cwd.to_path_buf());
        resolver::parse(
            DiagnosticInput {
                cwd: &cwd,
                program: &self.command.program,
                args: &self.command.args,
                stdout,
                stderr,
            },
            ParseOptions {
                cargo_json: self.cargo_json,
                text: self.text,
            },
        )
        .into_iter()
        .map(|diagnostic| Diagnostic::from_resolver(stage, diagnostic))
        .collect()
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
            assert!(
                plan.collect(Path::new("."), Stage::Build, "file.cpp:1:2: error: bad", "")
                    .is_empty()
            );
        }
        let plan = prepare_capture(Stage::Build, &command, OutputMode::CaptureErrors);
        assert_eq!(plan.mode, OutputMode::Capture);
        assert_eq!(plan.command.args, ["check", "--message-format=json"]);
        assert_eq!(command.args, ["check"]);
        let command = CommandSpec::new("make");
        let plan = prepare_capture(Stage::Build, &command, OutputMode::CaptureErrors);
        assert_eq!(plan.mode, OutputMode::Capture);
        assert_eq!(plan.command.as_ref(), &command);
        assert_eq!(
            plan.collect(Path::new("."), Stage::Build, "file.cpp:1:2: error: bad", "")
                .len(),
            1
        );
    }

    #[test]
    fn stage_adapter_is_lossless_and_preserves_old_reports() {
        let cwd = Path::new(".");
        let command = CommandSpec::new("cargo").args(["check"]);
        let stdout = r#"{"reason":"compiler-message","package_id":"fixture","target":{"name":"fixture","src_path":"<generated>"},"message":{"level":"error","message":"cannot find `missing`","code":{"code":"E0425"},"spans":[{"file_name":"<generated>","line_start":2,"column_start":3,"line_end":2,"column_end":4,"is_primary":true,"label":"here","suggested_replacement":"found"}],"children":[{"level":"help","message":"try another value"}],"rendered":"rendered error"}}"#;
        let stderr = "<generated>:1:2: note: irrelevant\nfile.cpp:1:2: error: bad\n";
        let plan = prepare_capture(Stage::Lint, &command, OutputMode::CaptureErrors);
        let direct = resolver::parse(
            DiagnosticInput {
                cwd,
                program: &plan.command.program,
                args: &plan.command.args,
                stdout,
                stderr,
            },
            ParseOptions::default(),
        );
        let wrapped = plan.collect(cwd, Stage::Lint, stdout, stderr);
        assert_eq!(wrapped.len(), 2);
        let expected = serde_json::to_value(&direct).unwrap();
        for (index, diagnostic) in wrapped.iter().enumerate() {
            assert_eq!(diagnostic.stage, Stage::Lint);
            let mut json = serde_json::to_value(diagnostic).unwrap();
            assert_eq!(
                json.as_object_mut().unwrap().remove("stage").unwrap(),
                "lint"
            );
            assert_eq!(json, expected[index]);
            // Legacy consumers still deserialize the same flat schema and
            // reports recorded before backtrace/symbol fields were available.
            json["stage"] = "lint".into();
            json.as_object_mut().unwrap().remove("backtrace");
            json.as_object_mut().unwrap().remove("symbols");
            let old: Diagnostic = serde_json::from_value(json).unwrap();
            assert!(old.backtrace.is_empty());
            assert!(old.symbols.is_empty());
        }
    }
}
