// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Maven and plain javac diagnostics, independent of the forwarding backend.
use super::cpp::{clean, unprefix};
use symbol_to_source_resolver::source_inventory::SourceInventory;
use super::{Diagnostic, DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol};
use crate::{CommandSpec, Stage};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn is_java(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "java")
}

struct Raw<'a> {
    path: &'a str,
    line: usize,
    column: Option<usize>,
    severity: &'a str,
    message: &'a str,
}

fn diagnostic_line(line: &str) -> Option<Raw<'_>> {
    let line = line.trim_start();
    let line = line.strip_prefix("| ").unwrap_or(line).trim_start();
    let severity = if line.starts_with("[WARNING]") { "warning" } else { "error" };
    let text = unprefix(line);
    // Maven compiler plugin: /absolute/Main.java:[line,column] message
    if let Some((path, tail)) = text.rsplit_once(":[")
        && is_java(Path::new(path))
        && let Some((position, message)) = tail.split_once(']')
        && let Some((row, column)) = position.split_once(',')
    {
        return Some(Raw { path, line: row.trim().parse().ok()?, column: Some(column.trim().parse().ok()?), severity, message: message.trim_start() });
    }
    // javac (also forwarded by Ninja, Make, Gradle and custom commands).
    for (severity, marker) in [("error", ": error: "), ("warning", ": warning: "), ("note", ": note: ")] {
        if let Some((prefix, message)) = text.split_once(marker)
            && let Some((path, row)) = prefix.rsplit_once(':')
            && is_java(Path::new(path))
        {
            return Some(Raw { path, line: row.parse().ok()?, column: None, severity, message });
        }
    }
    None
}

fn symbol_name(detail: &str) -> Option<String> {
    let text = detail.strip_prefix("symbol:")?.trim_start();
    let (_, name) = text.split_once(char::is_whitespace)?;
    let name = name.trim().split('(').next()?.trim();
    if name.len() > 256 || !name.split('.').all(|part| {
        let mut chars = part.chars();
        chars.next().is_some_and(|ch| ch.is_alphabetic() || ch == '_' || ch == '$')
            && chars.all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$')
    }) { return None; }
    Some(name.into())
}

pub(crate) fn parse(command: &CommandSpec, cwd: &Path, stage: Stage, stdout: &str, stderr: &str) -> Vec<Diagnostic> {
    if !stdout.lines().chain(stderr.lines()).any(|line| diagnostic_line(&clean(line)).is_some()) {
        return Vec::new();
    }
    let inventory = SourceInventory::discover(cwd, &command.args, stdout, stderr);
    let mut result = Vec::<Diagnostic>::new();
    let mut seen = BTreeMap::new();
    for stream in [stdout, stderr] {
        let mut previous: Option<usize> = None;
        for text in stream.lines() {
            let text = clean(text);
            if let Some(raw) = diagnostic_line(&text) {
                let file = inventory.resolve(raw.path);
                let key = (file.clone(), raw.path.to_owned(), raw.line, raw.column, raw.severity.to_owned(), raw.message.to_owned());
                if let Some(index) = seen.get(&key) {
                    previous = Some(*index);
                    continue;
                }
                let index = result.len();
                previous = Some(index);
                seen.insert(key, index);
                result.push(Diagnostic {
                    stage, language: DiagnosticLanguage::Java, compiler: "javac".into(),
                    severity: raw.severity.into(), code: None, message: raw.message.into(),
                    file: file.clone(), line: Some(raw.line), column: raw.column,
                    locations: vec![DiagnosticLocation {
                        file, reported_file: raw.path.into(), line: raw.line, column: raw.column.unwrap_or(0),
                        line_end: raw.line, column_end: raw.column.unwrap_or(0), primary: true,
                        label: None, suggested_replacement: None,
                    }],
                    children: Vec::new(), dependencies: Default::default(), symbols: Vec::new(),
                    package_id: None, target: None, rendered: Some(text),
                });
            } else if let Some(index) = previous {
                let detail = unprefix(&text).trim();
                if detail.starts_with("symbol:") || detail.starts_with("location:") {
                    let diagnostic = &mut result[index];
                    if let Some(name) = symbol_name(detail)
                        && !diagnostic.symbols.iter().any(|symbol| symbol.name == name)
                    {
                        diagnostic.symbols.push(DiagnosticSymbol { name, candidate_files: Vec::new() });
                    }
                    if !diagnostic.children.iter().any(|note| note.message == detail) {
                        diagnostic.children.push(DiagnosticNote {
                            severity: "note".into(), message: detail.into(), locations: Vec::new(), children: Vec::new(),
                        });
                    }
                } else if detail.starts_with("BUILD FAILURE") || detail.starts_with("BUILD SUCCESS") || detail.is_empty() {
                    previous = None;
                } else if detail.starts_with('^') && result[index].column.is_none() {
                    // Plain javac's caret is often the only column indicator.
                    // A tab changes the display column, so don't guess.
                    let original = text.trim_start_matches("| ");
                    if !original.contains('\t') {
                        let column = original.chars().take_while(|ch| *ch != '^').count() + 1;
                        result[index].column = Some(column);
                        result[index].locations[0].column = column;
                        result[index].locations[0].column_end = column;
                    }
                }
            }
        }
    }
    let files: BTreeSet<_> = result.iter().filter_map(|d| d.file.clone()).collect();
    let dependencies = inventory.java_dependencies(&files);
    for diagnostic in &mut result {
        if let Some(deps) = diagnostic.file.as_ref().and_then(|file| dependencies.get(file)) {
            diagnostic.dependencies = deps.clone();
        }
    }
    let names: BTreeSet<_> = result.iter().flat_map(|d| d.symbols.iter().map(|symbol| symbol.name.clone())).collect();
    if !names.is_empty() {
        let preferred = result.iter().flat_map(|d| d.file.iter().chain(&d.dependencies.transitive)).cloned().collect();
        let matches = inventory.resolve_symbols(DiagnosticLanguage::Java, preferred, &names, vec![]);
        for symbol in result.iter_mut().flat_map(|d| &mut d.symbols) {
            symbol.candidate_files = matches.get(&symbol.name).cloned().unwrap_or_default();
        }
    }
    result
}
