// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::{Diagnostic, DiagnosticFrame, DiagnosticFrameKind as Kind, DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol};
use crate::{CommandSpec, Stage};
use super::text::{clean, unprefix, RawLocation, reported_location};
use super::enrichment::{self, Inventories};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use symbol_to_source_resolver::cargo_rust::RustSourceRoot;
use symbol_to_source_resolver::source_inventory::{
    resolve_cargo_path, resolve_cargo_target,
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
    let (program, start) = crate::environment::native_command(command);
    if !is_cargo(program) {
        return None;
    }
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
    #[serde(default)]
    expansion: Option<Box<Expansion>>,
}

#[derive(Deserialize)]
struct Expansion {
    span: Span,
    macro_decl_name: String,
    def_site_span: Option<Span>,
}

struct Context<'a> {
    cwd: &'a Path,
    manifest: Option<&'a Path>,
    target: Option<&'a Path>,
}

impl Context<'_> {
    fn frame(&self, kind: Kind, message: &str, span: &Span) -> DiagnosticFrame {
        DiagnosticFrame {
            kind, message: message.into(),
            file: resolve_cargo_path(&span.file_name, self.cwd, self.manifest, self.target),
            reported_file: Some(span.file_name.clone()),
            line: (span.line_start > 0).then_some(span.line_start),
            column: (span.column_start > 0).then_some(span.column_start),
        }
    }

    fn expansion(&self, span: &Span, frames: &mut Vec<DiagnosticFrame>) {
        let mut current = span;
        while let Some(expansion) = &current.expansion {
            frames.push(self.frame(Kind::MacroExpansion, &expansion.macro_decl_name, &expansion.span));
            if let Some(definition) = &expansion.def_site_span {
                frames.push(self.frame(Kind::MacroDefinition, &expansion.macro_decl_name, definition));
            }
            current = &expansion.span;
        }
    }

    fn backtrace(&self, diagnostic: &RustcDiagnostic, child: bool, frames: &mut Vec<DiagnosticFrame>) {
        if child && diagnostic.spans.is_empty() {
            frames.push(DiagnosticFrame::unlocated(Kind::CompilerContext, &diagnostic.message));
        }
        for span in &diagnostic.spans {
            if child || !span.is_primary {
                frames.push(self.frame(Kind::RelatedLocation,
                    span.label.as_deref().unwrap_or(&diagnostic.message), span));
            }
            self.expansion(span, frames);
        }
        for note in &diagnostic.children {
            self.backtrace(note, true, frames);
        }
    }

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
pub(super) fn parse(inventories: &Inventories, stdout: &str, cwd: &Path, stage: Stage) -> Vec<Diagnostic> {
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
        let mut backtrace = Vec::new();
        context.backtrace(&diagnostic, false, &mut backtrace);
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
            backtrace,
            // rustc's diagnostic events do not describe file dependencies.
            dependencies: Default::default(),
            symbols: Vec::new(),
            package_id: message.package_id,
            target: message.target.map(|target| target.name),
            rendered: diagnostic.rendered,
        })
    }).collect();
    enrich(inventories, &mut result, roots, units);
    result
}

fn stack_position(source: &str) -> Option<(&str, usize, Option<usize>)> {
    let raw = reported_location(source.trim_end_matches(':'))?;
    Some((raw.path, raw.line, raw.column))
}

/// Rust compiler panics can report a textual stack, separate from Cargo JSON.
/// Require an explicit compiler-panic marker; ordinary Rust test panics are
/// not compiler diagnostics.
pub(crate) fn compiler_panics(cwd: &Path, stage: Stage, stdout: &str, stderr: &str) -> Vec<Diagnostic> {
    let mut result = Vec::new();
    for stream in [stdout, stderr] {
        let mut lines = stream.lines().map(clean).peekable();
        while let Some(line) = lines.next() {
            let header = unprefix(&line);
            if !(header.starts_with("thread 'rustc'") && header.contains("panicked at "))
                && !header.starts_with("error: internal compiler error")
            {
                continue;
            }
            let mut rendered = line.clone();
            let mut stack = false;
            for _ in 0..8 {
                let Some(next) = lines.peek() else { break; };
                let text = unprefix(next);
                if text.starts_with("stack backtrace:") {
                    rendered.push('\n');
                    rendered.push_str(&lines.next().unwrap());
                    stack = true;
                    break;
                }
                if text.starts_with("error:") || text.starts_with("thread ") || text.starts_with('{') {
                    break;
                }
                rendered.push('\n');
                rendered.push_str(&lines.next().unwrap());
            }
            if !stack { continue; }
            let mut backtrace = Vec::<DiagnosticFrame>::new();
            while let Some(next) = lines.peek() {
                let text = unprefix(next);
                if let Some((number, symbol)) = text.split_once(": ")
                    && number.parse::<usize>().is_ok() && !symbol.is_empty()
                {
                    backtrace.push(DiagnosticFrame::unlocated(Kind::StackFrame, symbol));
                } else if let Some(source) = text.strip_prefix("at ")
                    && let Some(frame) = backtrace.last_mut()
                    && frame.reported_file.is_none()
                    && let Some((file, line, column)) = stack_position(source)
                {
                    frame.reported_file = Some(file.into());
                    frame.file = resolve_cargo_path(file, cwd, None, None);
                    frame.line = (line > 0).then_some(line);
                    frame.column = column.filter(|column| *column > 0);
                } else {
                    break;
                }
                rendered.push('\n');
                rendered.push_str(&lines.next().unwrap());
            }
            if backtrace.is_empty() || result.iter().any(|d: &Diagnostic| d.message == header && d.backtrace == backtrace) {
                continue;
            }
            let position = header.split_once("panicked at ").and_then(|(_, site)| stack_position(site));
            let locations: Vec<_> = position.into_iter().map(|(file, line, column)| {
                RawLocation { path: file, line, column }.resolved(resolve_cargo_path(file, cwd, None, None), true)
            }).collect();
            result.push(Diagnostic {
                file: locations.first().and_then(|location| location.file.clone()),
                line: position.map(|(_, line, _)| line).filter(|line| *line > 0),
                column: position.and_then(|(_, _, column)| column).filter(|column| *column > 0),
                locations,
                backtrace, rendered: Some(rendered),
                ..Diagnostic::new(stage, DiagnosticLanguage::Rust, "rustc", "error", header)
            });
        }
    }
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

fn enrich(inventories: &Inventories, diagnostics: &mut [Diagnostic], roots: Vec<RustSourceRoot>, units: Vec<Option<PathBuf>>) {
    for diagnostic in diagnostics.iter_mut().filter(|d| d.severity == "error") {
        if let Some(name) = rust_symbol(&diagnostic.message) {
            diagnostic.symbols.push(DiagnosticSymbol { name, candidate_files: Vec::new() });
        }
    }
    let unit_set: BTreeSet<_> = diagnostics.iter().zip(&units).filter(|(d, _)| d.severity == "error")
        .filter_map(|(_, unit)| unit.clone()).collect();
    if unit_set.is_empty() && diagnostics.iter().all(|d| d.symbols.is_empty()) { return; }
    // Cargo already reported the crate roots. Never invoke cargo metadata.
    inventories.with_rust(&roots, |inventory| {
        let dependencies = inventory.rust_dependencies(&unit_set);
        enrichment::assign_dependencies(diagnostics, units, &dependencies);
        enrichment::resolve_symbols(inventory, DiagnosticLanguage::Rust, diagnostics, roots.clone());
    });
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
        for engine in ["docker", "podman"] {
            let wrapped = CommandSpec::new(engine).args([
                "exec", "--interactive", "--workdir", "/project",
                "--user", "1000:1000", "--env", "MODE=dev", "--", "container-id",
                "cargo", "test", "--", "--nocapture",
            ]);
            let adjusted = json_command(&wrapped).unwrap();
            let mut expected = wrapped.args.clone();
            expected.insert(expected.len() - 2, "--message-format=json".into());
            assert_eq!(adjusted.args, expected);
            assert_eq!(wrapped.args.last().unwrap(), "--nocapture");
        }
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
        let inventories = Inventories::new(Path::new("."), &[], input, "");
        let diagnostics = parse(&inventories, input, Path::new("."), Stage::Build);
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
