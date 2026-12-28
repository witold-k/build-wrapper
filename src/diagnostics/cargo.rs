// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::paths;
use super::{Diagnostic, DiagnosticLanguage, DiagnosticLocation, DiagnosticNote};
use crate::{CommandSpec, Stage};
use serde::Deserialize;
use std::path::{Path, PathBuf};

fn is_cargo(program: &str) -> bool {
    matches!(
        Path::new(program).file_name().and_then(|name| name.to_str()),
        Some("cargo" | "cargo.exe")
    )
}

/// Change only the execution copy, after validation-cache lookup. Cargo's
/// install subcommand does not support this option. Never add a new command.
pub(crate) fn json_command(command: &CommandSpec) -> Option<CommandSpec> {
    let args = &command.args;
    let start = if is_cargo(&command.program) {
        0
    } else if args.first().is_some_and(|arg| arg == "run")
        && args.get(1).is_some_and(|arg| arg == "--manifest-path")
        && args.get(3).is_some_and(|arg| arg == "--executable")
    {
        // Exact executable-mode prefix produced by ExecutionEnvironment::Pixi,
        // including a custom PIXI_BIN and optional environment name.
        let separator = args.iter().position(|arg| arg == "--")?;
        if !is_cargo(args.get(separator + 1)?) {
            return None;
        }
        separator + 2
    } else {
        return None;
    };
    let subcommand = args.get(start)?;
    if !matches!(
        subcommand.as_str(),
        "build" | "check" | "clippy" | "test" | "rustc"
    ) {
        return None;
    }
    let end = args[start..]
        .iter()
        .position(|arg| arg == "--")
        .map_or(args.len(), |index| start + index);
    let mut execution = command.clone();
    for (index, arg) in args[start..end].iter().enumerate() {
        let format = if arg == "--message-format" {
            args.get(start + index + 1).map(String::as_str)?
        } else if let Some(format) = arg.strip_prefix("--message-format=") {
            format
        } else {
            continue;
        };
        // Respect explicitly configured formats rather than overriding them.
        return format
            .split(',')
            .any(|value| value == "json" || value.starts_with("json-"))
            .then_some(execution);
    }
    execution.args.insert(end, "--message-format=json".into());
    Some(execution)
}

#[derive(Deserialize)]
struct Message {
    reason: String,
    package_id: Option<String>,
    manifest_path: Option<PathBuf>,
    target: Option<Target>,
    message: Option<RustcDiagnostic>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    src_path: PathBuf,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct RustcDiagnostic {
    level: String,
    message: String,
    code: Option<Code>,
    #[serde(default)]
    spans: Vec<Span>,
    #[serde(default)]
    children: Vec<RustcDiagnostic>,
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct Span {
    file_name: String,
    line_start: usize,
    column_start: usize,
    line_end: usize,
    column_end: usize,
    is_primary: bool,
    label: Option<String>,
    suggested_replacement: Option<String>,
}

struct Context<'a> {
    cwd: &'a Path,
    manifest: Option<&'a Path>,
    target: Option<&'a Path>,
}

impl Context<'_> {
    fn locations(&self, spans: Vec<Span>) -> Vec<DiagnosticLocation> {
        spans.into_iter().map(|span| DiagnosticLocation {
            file: paths::resolve(&span.file_name, self.cwd, self.manifest, self.target),
            reported_file: span.file_name,
            line: span.line_start,
            column: span.column_start,
            line_end: span.line_end,
            column_end: span.column_end,
            primary: span.is_primary,
            label: span.label,
            suggested_replacement: span.suggested_replacement,
        }).collect()
    }

    fn note(&self, diagnostic: RustcDiagnostic) -> DiagnosticNote {
        DiagnosticNote {
            severity: diagnostic.level,
            message: diagnostic.message,
            locations: self.locations(diagnostic.spans),
            children: diagnostic.children.into_iter().map(|child| self.note(child)).collect(),
        }
    }
}

/// Cargo emits one JSON object per line, intermixed with ordinary test output.
/// Ignore unrelated events and invalid lines; never turn parsing into a
/// build failure or substitute a guessed location.
pub(crate) fn parse(stdout: &str, cwd: &Path, stage: Stage) -> Vec<Diagnostic> {
    stdout.lines().filter_map(|line| {
        let message: Message = serde_json::from_str(line).ok()?;
        if message.reason != "compiler-message" {
            return None;
        }
        let diagnostic = message.message?;
        let context = Context {
            cwd,
            manifest: message.manifest_path.as_deref(),
            target: message.target.as_ref().map(|t| t.src_path.as_path()),
        };
        let locations = context.locations(diagnostic.spans);
        let primary = locations.iter().find(|location| location.primary);
        Some(Diagnostic {
            stage,
            language: DiagnosticLanguage::Rust,
            compiler: "rustc".into(),
            severity: diagnostic.level,
            code: diagnostic.code.map(|code| code.code),
            message: diagnostic.message,
            file: primary.and_then(|location| location.file.clone()),
            line: primary.map(|location| location.line),
            column: primary.map(|location| location.column),
            locations,
            children: diagnostic.children.into_iter().map(|child| context.note(child)).collect(),
            // rustc's diagnostic events do not describe file dependencies.
            dependencies: Default::default(),
            package_id: message.package_id,
            target: message.target.map(|target| target.name),
            rendered: diagnostic.rendered,
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_supported_cargo_commands_are_adjusted() {
        let original = CommandSpec::new("cargo").args(["test", "--release", "--", "--nocapture"]);
        let effective = json_command(&original).unwrap();
        assert_eq!(original.args, ["test", "--release", "--", "--nocapture"]);
        assert_eq!(
            effective.args,
            ["test", "--release", "--message-format=json", "--", "--nocapture"]
        );
        let pixi = CommandSpec::new("/custom/pixi").args([
            "run", "--manifest-path", "/tmp/pixi.toml", "--executable",
            "--environment", "dev", "--", "cargo", "clippy", "--release",
        ]);
        assert_eq!(
            json_command(&pixi).unwrap().args.last().unwrap(),
            "--message-format=json"
        );
        for args in [
            vec!["install", "--path", "."],
            vec!["metadata", "--format-version=1"],
            vec!["build", "--message-format=human"],
            vec!["test", "--message-format", "short"],
        ] {
            assert!(json_command(&CommandSpec::new("cargo").args(args)).is_none());
        }
        let explicit = CommandSpec::new("cargo").args(["check", "--message-format=json"]);
        assert_eq!(json_command(&explicit).unwrap(), explicit);
        assert!(json_command(&CommandSpec::new("other").args(["build"])).is_none());
    }

    #[test]
    fn ignores_non_diagnostics_and_preserves_unresolved_locations() {
        let input = r#"
ordinary output
{"reason":"compiler-artifact"}
{"reason":"compiler-message","message":{"level":"error","message":"failure","code":{"code":"E0000"},"spans":[{"file_name":"<generated>","line_start":2,"column_start":3,"line_end":2,"column_end":4,"is_primary":true}],"children":[{"level":"help","message":"use another value"}]}}
"#;
        let diagnostics = parse(input, Path::new("."), Stage::Build);
        assert_eq!(diagnostics.len(), 1);
        let diagnostic = &diagnostics[0];
        assert_eq!(diagnostic.code.as_deref(), Some("E0000"));
        assert!(diagnostic.file.is_none());
        assert_eq!(diagnostic.line, Some(2));
        assert_eq!(diagnostic.column, Some(3));
        assert_eq!(diagnostic.locations[0].reported_file, "<generated>");
        assert_eq!(diagnostic.children[0].severity, "help");
        assert!(!diagnostic.dependencies.complete);
    }
}
