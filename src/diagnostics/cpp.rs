// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! GCC/Clang-style diagnostics independent of the command that forwards them.
use symbol_to_source_resolver::source_inventory::{SourceInventory, is_cpp_unit as is_unit, cpp_language as language};
use super::text::{clean, unprefix, reported_location, RawLocation};
use super::enrichment::{self, Inventories};
use super::{Diagnostic, DiagnosticFrame, DiagnosticFrameKind as Kind, DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol};
use crate::{CommandSpec, Stage};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn location(text: &str) -> Option<RawLocation<'_>> {
    let location = reported_location(text)?;
    language(Path::new(location.path))?;
    Some(location)
}

fn diagnostic_line(line: &str) -> Option<(RawLocation<'_>, &str, &str)> {
    let line = unprefix(line);
    for (marker, pattern) in [
        ("fatal error", ": fatal error: "),
        ("error", ": error: "),
        ("warning", ": warning: "),
        ("note", ": note: "),
        ("remark", ": remark: "),
    ] {
        if let Some((prefix, message)) = line.split_once(pattern)
            && let Some(location) = location(prefix)
        {
            return Some((location, marker, message));
        }
    }
    None
}

// Clang sometimes reports macro notes in virtual/extensionless source files.
fn extra_note(line: &str) -> Option<(RawLocation<'_>, &str, &str)> {
    let (prefix, message) = unprefix(line).split_once(": note: ")?;
    let raw = reported_location(prefix)?;
    if Path::new(raw.path).extension().is_some_and(|ext| ext == "java" || ext == "rs") { return None; }
    if raw.path.starts_with('<') || note_kind(message) != Kind::RelatedLocation {
        Some((raw, "note", message))
    } else {
        None
    }
}

fn include_line(line: &str) -> Option<RawLocation<'_>> {
    let line = unprefix(line);
    let path = line.strip_prefix("In file included from ").or_else(|| line.strip_prefix("from "))?;
    reported_location(path.trim_end_matches([':', ',']))
}

fn resolved(raw: &RawLocation<'_>, inventory: &SourceInventory, primary: bool) -> DiagnosticLocation {
    raw.resolved(inventory.resolve(raw.path), primary)
}

fn note_kind(message: &str) -> Kind {
    if message.contains("expanded from macro") || message.contains("in expansion of macro")
        || message.contains("expanded from here")
    {
        Kind::MacroExpansion
    } else if message.contains("instantiation") || message.contains("required from")
        || message.contains("required by substitution") || message.contains("requested here")
        || message.contains("substitution of")
    {
        Kind::TemplateInstantiation
    } else {
        Kind::RelatedLocation
    }
}

/// GCC emits a context prefix before the error, rather than a severity-tagged note.
fn context_frame(line: &str, inventory: &SourceInventory) -> Option<DiagnosticFrame> {
    let (prefix, message) = unprefix(line).split_once(": ")?;
    let message = message.trim();
    let kind = if ["In instantiation of", "In substitution of", "required from",
        "recursively required from", "required by substitution", "in constexpr expansion"]
        .iter().any(|marker| message.starts_with(marker))
    {
        Kind::TemplateInstantiation
    } else if message.starts_with("in expansion of macro") {
        Kind::MacroExpansion
    } else if ["In function", "In member function", "In constructor", "In destructor",
        "In lambda function", "At global scope"].iter().any(|marker| message.starts_with(marker))
    {
        Kind::CompilerContext
    } else {
        return None;
    };
    if let Some(raw) = reported_location(prefix) {
        let location = resolved(&raw, inventory, false);
        return Some(DiagnosticFrame::from_location(kind, message, &location));
    }
    // GCC's "file: In instantiation of ..." names a file but no position.
    if language(Path::new(prefix)).is_none() && !prefix.contains(['/', '\\']) { return None; }
    let mut frame = DiagnosticFrame::unlocated(kind, message);
    frame.reported_file = Some(prefix.into());
    frame.file = inventory.resolve(prefix);
    Some(frame)
}

fn source_excerpt(line: &str) -> bool {
    [line.trim(), unprefix(line)].iter().any(|text| {
        text.is_empty() || text.starts_with(['|', '^', '~'])
            || text.split_once('|').is_some_and(|(number, _)| number.trim().parse::<usize>().is_ok())
    })
}

fn compiler(command: &CommandSpec, stdout: &str, stderr: &str) -> &'static str {
    let name = Path::new(&command.program).file_name().and_then(|v| v.to_str()).unwrap_or("");
    if name.contains("clang") || stdout.contains("error generated.") || stderr.contains("error generated.")
        || stdout.contains("errors generated.") || stderr.contains("errors generated.")
    {
        "clang"
    } else if name.contains("gcc") || name.contains("g++") {
        "gcc"
    } else {
        "gcc_or_clang"
    }
}

/// Only extract explicitly named entities from recognized compiler messages.
/// Other quoted strings (filenames, literals, etc.) are not symbol queries.
fn symbol_query(message: &str) -> Option<String> {
    let markers = [
        "use of undeclared identifier", "unknown type name", "no member named",
        "no type named", "was not declared", "does not name a type", "undeclared",
        "undefined reference to", "unresolved external symbol",
    ];
    if !markers.iter().any(|marker| message.contains(marker)) {
        return None;
    }
    let quoted = [('‘', '’'), ('\'', '\''), ('`', '\''), ('"', '"')].into_iter()
        .filter_map(|(open, close)| {
            let (before, text) = message.split_once(open)?;
            let (name, _) = text.split_once(close)?;
            Some((before.len(), name))
        })
        .min_by_key(|(index, _)| *index)?.1;
    // Linker demangling often supplies an argument list. The resolver
    // searches the declaration name, not the overload signature.
    let name = quoted.split('(').next()?.trim().trim_start_matches("::");
    if name.is_empty() || name.len() > 256 || !name.split("::").all(|part| {
        let mut chars = part.chars();
        chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
            && chars.all(|c| c == '_' || c.is_alphanumeric())
    }) {
        return None;
    }
    Some(name.to_owned())
}

/// GNU/LLVM linker messages can contain an explicit source path but no
/// source line. Never substitute symbol definition candidates for the
/// actual failing location. Unlocated linker messages retain a null file.
fn linker_message(line: &str) -> Option<(&str, Option<RawLocation<'_>>)> {
    let line = unprefix(line);
    let (prefix, name) = line.split_once(": undefined reference to ")?;
    if name.is_empty() { return None; }
    let path = prefix.rsplit_once(":(").map_or(prefix, |(path, _)| path);
    let path = path.rsplit(": ").next()?;
    let located = location(path).or_else(|| {
        language(Path::new(path)).map(|_| RawLocation { path, line: 0, column: None })
    });
    Some((line.get(prefix.len() + 2..)?, located))
}

#[derive(Default)]
struct TraceContext {
    includes: Vec<DiagnosticLocation>,
    pending: Vec<DiagnosticFrame>,
    previous: Option<usize>,
}

/// Parse both streams: Ninja commonly forwards compiler stderr through its
/// own stdout. Only compiler or linker messages trigger artefact discovery.
pub(super) fn parse(command: &CommandSpec, inventories: &Inventories, stage: Stage, stdout: &str, stderr: &str) -> Vec<Diagnostic> {
    if !stdout.lines().chain(stderr.lines()).any(|line| {
        let text = clean(line);
        diagnostic_line(&text).is_some() || linker_message(&text).is_some()
    }) {
        return Vec::new();
    }
    let inventory = inventories.native();
    let compiler = compiler(command, stdout, stderr);
    let mut result = Vec::new();
    let mut units = Vec::<Option<PathBuf>>::new();
    for stream in [stdout, stderr] {
        let mut context = TraceContext::default();
        let mut lines = stream.lines().map(clean).peekable();
        while let Some(line) = lines.next() {
            if let Some(location) = include_line(&line) {
                let location = resolved(&location, inventory, false);
                context.pending.push(DiagnosticFrame::from_location(Kind::Include, unprefix(&line), &location));
                context.includes.push(location);
                context.previous = None;
                continue;
            }
            let Some((raw, severity, message)) = diagnostic_line(&line)
                .or_else(|| context.previous.and_then(|_| extra_note(&line))) else {
                if let Some(frame) = context_frame(&line, inventory) {
                    context.pending.push(frame);
                    context.previous = None;
                    continue;
                }
                if let Some((message, reported)) = linker_message(&line) {
                    let file = reported.as_ref().and_then(|location| inventory.resolve(location.path));
                    let unit = file.as_ref().filter(|path| is_unit(path)).cloned();
                    let lang = reported.as_ref().and_then(|location| language(Path::new(location.path))).unwrap_or(DiagnosticLanguage::COrCpp);
                    let line_number = reported.as_ref().map(|location| location.line).filter(|line| *line > 0);
                    let column = reported.as_ref().and_then(|location| location.column);
                    let locations = reported.as_ref().map(|location| resolved(location, inventory, true)).into_iter().collect();
                    context.previous = Some(result.len());
                    units.push(unit);
                    let diagnostic = Diagnostic::new(stage, lang, "linker", "error", message);
                    result.push(Diagnostic {
                        file, line: line_number, column, locations,
                        backtrace: std::mem::take(&mut context.pending), rendered: Some(line),
                        ..diagnostic
                    });
                    context.includes.clear();
                    context.pending.clear();
                } else if !source_excerpt(&line)
                    // Older Clang and GCC without line numbers print a plain
                    // source line followed by a caret/range. Keep its note.
                    && !lines.peek().is_some_and(|next| unprefix(next).starts_with(['^', '~']))
                {
                    // Do not associate a stale context with a later unrelated error.
                    context = TraceContext::default();
                }
                continue;
            };
            let primary = resolved(&raw, inventory, true);
            let unit = primary.file.as_ref().filter(|path| is_unit(path)).cloned()
                .or_else(|| context.includes.iter().rev().filter_map(|location: &DiagnosticLocation| location.file.as_ref()).find(|path| is_unit(path)).cloned());
            let mut locations = vec![primary.clone()];
            locations.append(&mut context.includes);
            let severity = if severity == "fatal error" { "error" } else { severity };
            let (message, code) = if let Some((message, code)) = message.rsplit_once(" [-W")
                && let Some(code) = code.strip_suffix(']')
            {
                (message, Some(format!("-W{code}")))
            } else {
                (message, None)
            };
            // A note is a related location, not a second primary error.
            if severity == "note"
                && let Some(index) = context.previous
            {
                let prior: &mut Diagnostic = &mut result[index];
                prior.backtrace.append(&mut context.pending);
                prior.backtrace.push(DiagnosticFrame::from_location(note_kind(message), message, &primary));
                prior.children.push(DiagnosticNote {
                    severity: severity.into(), message: message.into(), locations, children: Vec::new(),
                });
                continue;
            }
            let mut lang = language(Path::new(raw.path)).unwrap();
            if lang == DiagnosticLanguage::COrCpp
                && let Some(unit) = &unit
                && let Some(known) = language(unit)
            {
                lang = known;
            }
            context.previous = Some(result.len());
            units.push(unit);
            let diagnostic = Diagnostic::new(stage, lang, compiler, severity, message);
            result.push(Diagnostic {
                code, file: primary.file, line: Some(raw.line), column: raw.column,
                locations, backtrace: std::mem::take(&mut context.pending), rendered: Some(line),
                ..diagnostic
            });
        }
    }
    // Deduplicate only complete diagnostics, after their notes and trace have
    // arrived. The same template error can carry distinct instantiation chains.
    let mut seen = BTreeSet::new();
    let (mut result, units): (Vec<_>, Vec<_>) = result.into_iter().zip(units)
        .filter(|(d, unit)| seen.insert((
            d.locations.first().map(|location| location.reported_file.clone()),
            d.line, d.column, d.severity.clone(), d.message.clone(), unit.clone(), d.backtrace.clone(),
        )))
        .unzip();
    let dependencies = inventory.cpp_dependencies(&units.iter().flatten().cloned().collect());
    enrichment::assign_dependencies(&mut result, units, &dependencies);
    for diagnostic in result.iter_mut().filter(|d| d.severity == "error") {
        if let Some(name) = symbol_query(&diagnostic.message) {
            diagnostic.symbols.push(DiagnosticSymbol { name, candidate_files: Vec::new() });
        }
    }
    enrichment::resolve_symbols(inventory, DiagnosticLanguage::COrCpp, &mut result, vec![]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_messages_from_build_tool_prefixes() {
        for line in [
            "| /project/main.c:4:2: error: bad",
            "[ERROR] /project/main.c:4:2: error: bad",
            "warning: crate@1.2: /project/main.c:4:2: error: bad",
            "cargo:warning=/project/main.c:4:2: error: bad",
            "/project/main.c:4:2: error: bad",
        ] {
            let (location, severity, message) = diagnostic_line(line).unwrap();
            assert_eq!(location.path, "/project/main.c");
            assert_eq!(location.line, 4);
            assert_eq!(location.column, Some(2));
            assert_eq!(severity, "error");
            assert_eq!(message, "bad");
        }
        assert!(diagnostic_line("[ERROR] /project/main.java:4:2: error: bad").is_none());
    }
}
