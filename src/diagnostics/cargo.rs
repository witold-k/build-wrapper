// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::{Diagnostic, DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol};
use crate::{CommandSpec, Stage};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use symbol_to_source_resolver::cargo_rust::RustSourceRoot;
use symbol_to_source_resolver::source_inventory::{
    SourceInventory, resolve_cargo_path, resolve_cargo_target,
};

fn is_cargo(program: &str) -> bool {
    matches!(
        Path::new(program)
            .file_name()
            .and_then(|name| name.to_str()),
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
    } else if matches!(
        Path::new(&command.program)
            .file_name()
            .and_then(|name| name.to_str()),
        Some("docker" | "podman")
    ) && args.first().is_some_and(|arg| arg == "exec")
        && args.get(1).is_some_and(|arg| arg == "--interactive")
        && args.get(2).is_some_and(|arg| arg == "--workdir")
    {
        let separator = args.iter().position(|arg| arg == "--")?;
        // exec options, separator, pinned container ID, native executable/args
        if !is_cargo(args.get(separator + 2)?) {
            return None;
        }
        separator + 3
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
            file: resolve_cargo_path(&span.file_name, self.cwd, self.manifest, self.target),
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
pub(crate) fn parse(command: &CommandSpec, stdout: &str, cwd: &Path, stage: Stage) -> Vec<Diagnostic> {
    let mut roots = Vec::new();
    let mut units = Vec::new();
    let mut result: Vec<_> = stdout.lines().filter_map(|line| {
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
        let unit = message.target.as_ref().and_then(|target| resolve_cargo_target(&target.src_path));
        if let Some(unit) = &unit
            && let Some(target) = &message.target
        {
            roots.push(RustSourceRoot { path: unit.clone(), crate_name: target.name.clone() });
        }
        units.push(unit);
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
            symbols: Vec::new(),
            package_id: message.package_id,
            target: message.target.map(|target| target.name),
            rendered: diagnostic.rendered,
        })
    }).collect();
    enrich(command, cwd, stdout, &mut result, roots, units);
    result
}

fn rust_symbol(message: &str) -> Option<String> {
    if !["cannot find", "unresolved import", "undeclared", "no method named", "no associated item named", "no field", "failed to resolve"].iter().any(|marker| message.contains(marker)) {
        return None;
    }
    let (_, tail) = message.split_once('`')?;
    let (name, _) = tail.split_once('`')?;
    let name = name.trim_start_matches("crate::").trim_start_matches("::");
    if name.len() > 256 || !name.split("::").all(|part| {
        let mut chars = part.chars();
        chars.next().is_some_and(|ch| ch == '_' || ch.is_alphabetic())
            && chars.all(|ch| ch == '_' || ch.is_alphanumeric())
    }) { return None; }
    Some(name.to_owned())
}

fn enrich(command: &CommandSpec, cwd: &Path, stdout: &str, diagnostics: &mut [Diagnostic], roots: Vec<RustSourceRoot>, units: Vec<Option<PathBuf>>) {
    let queries: BTreeSet<_> = diagnostics.iter().filter(|d| d.severity == "error")
        .filter_map(|d| rust_symbol(&d.message)).collect();
    let unit_set: BTreeSet<_> = diagnostics.iter().zip(&units).filter(|(d, _)| d.severity == "error")
        .filter_map(|(_, unit)| unit.clone()).collect();
    if queries.is_empty() && unit_set.is_empty() { return; }
    // Cargo already reported the crate roots. Never invoke cargo metadata or
    // cargo-expand for diagnostics; include bounded local source directories.
    let inventory = SourceInventory::discover_with_rust_roots(cwd, &command.args, stdout, "", &roots);
    let dependencies = inventory.rust_dependencies(&unit_set);
    for (diagnostic, unit) in diagnostics.iter_mut().zip(units) {
        if let Some(unit) = unit
            && let Some(dependencies) = dependencies.get(&unit)
        {
            diagnostic.dependencies = dependencies.clone();
        }
    }
    if queries.is_empty() { return; }
    let preferred = diagnostics.iter().flat_map(|d| d.file.iter().chain(&d.dependencies.transitive))
        .cloned().chain(roots.iter().map(|root| root.path.clone())).collect();
    let matches = inventory.resolve_symbols(DiagnosticLanguage::Rust, preferred, &queries, roots);
    for d in diagnostics.iter_mut().filter(|d| d.severity == "error") {
        if let Some(name) = rust_symbol(&d.message) {
            let candidate_files = matches.get(&name).cloned().unwrap_or_default();
            d.symbols.push(DiagnosticSymbol { name, candidate_files });
        }
    }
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
        let diagnostics = parse(&CommandSpec::new("cargo"), input, Path::new("."), Stage::Build);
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
