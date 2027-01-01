// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Lightweight shared compiler-output text and point locations.
use super::DiagnosticLocation;
use std::path::PathBuf;

pub(super) fn clean(line: &str) -> String {
    let mut result = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) { break; }
            }
        } else {
            result.push(ch);
        }
    }
    result
}

pub(super) fn unprefix(mut text: &str) -> &str {
    text = text.trim_start();
    for prefix in ["| ", "[ERROR] ", "[WARNING] ", "[INFO] ", "cargo:warning=", "cargo::warning="] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim_start();
        }
    }
    // Cargo forwards native build-script warnings with its package label.
    if let Some(rest) = text.strip_prefix("warning: ")
        && let Some((package, message)) = rest.split_once(": ")
        && package.contains('@')
        && !package.contains(char::is_whitespace)
    {
        text = message;
    }
    text
}

pub(super) struct RawLocation<'a> {
    pub path: &'a str,
    pub line: usize,
    pub column: Option<usize>,
}

pub(super) fn reported_location(text: &str) -> Option<RawLocation<'_>> {
    let (prefix, number) = text.rsplit_once(':')?;
    let number = number.parse().ok()?;
    let (path, line, column) = match prefix.rsplit_once(':') {
        Some((path, line)) if line.parse::<usize>().is_ok() => (path, line.parse().ok()?, Some(number)),
        _ => (prefix, number, None),
    };
    if path.is_empty() { return None; }
    Some(RawLocation { path, line, column })
}


impl RawLocation<'_> {
    pub(super) fn resolved(&self, file: Option<PathBuf>, primary: bool) -> DiagnosticLocation {
        DiagnosticLocation {
            file,
            reported_file: self.path.into(),
            line: self.line,
            column: self.column.unwrap_or(0),
            line_end: self.line,
            column_end: self.column.unwrap_or(0),
            primary,
            label: None,
            suggested_replacement: None,
        }
    }
}
