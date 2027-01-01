// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::Stage;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// Keep the public diagnostic schema compatible; the resolver owns these types.
pub use symbol_to_source_resolver::source_inventory::{
    DependencyScope, FileDependencies as DiagnosticDependencies, SourceLanguage as DiagnosticLanguage,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiagnosticLocation {
    /// Absolute path when it can be resolved; null for virtual/unknown files.
    pub file: Option<PathBuf>,
    pub reported_file: String,
    pub line: usize,
    pub column: usize,
    pub line_end: usize,
    pub column_end: usize,
    pub primary: bool,
    pub label: Option<String>,
    pub suggested_replacement: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiagnosticNote {
    pub severity: String,
    pub message: String,
    pub locations: Vec<DiagnosticLocation>,
    pub children: Vec<DiagnosticNote>,
}

/// Compiler-reported context; not a reconstructed call graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticFrameKind {
    MacroExpansion,
    MacroDefinition,
    TemplateInstantiation,
    Include,
    RelatedLocation,
    StackFrame,
    CompilerContext,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DiagnosticFrame {
    pub kind: DiagnosticFrameKind,
    pub message: String,
    /// Resolved source path, if known. Never inferred from symbol candidates.
    pub file: Option<PathBuf>,
    /// Original filename supplied by the compiler, including unresolved paths.
    pub reported_file: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl DiagnosticFrame {
    pub(super) fn from_location(
        kind: DiagnosticFrameKind,
        message: impl Into<String>,
        location: &DiagnosticLocation,
    ) -> Self {
        Self {
            kind, message: message.into(), file: location.file.clone(),
            reported_file: Some(location.reported_file.clone()),
            line: (location.line > 0).then_some(location.line),
            column: (location.column > 0).then_some(location.column),
        }
    }

    pub(super) fn unlocated(kind: DiagnosticFrameKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), file: None, reported_file: None, line: None, column: None }
    }
}

/// Syntactic symbol lookup results, not verified language-level bindings.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiagnosticSymbol {
    pub name: String,
    pub candidate_files: Vec<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub stage: Stage,
    pub language: DiagnosticLanguage,
    pub compiler: String,
    pub severity: String,
    pub code: Option<String>,
    pub message: String,
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub locations: Vec<DiagnosticLocation>,
    pub children: Vec<DiagnosticNote>,
    /// Ordered contextual frames emitted by the compiler. Empty when none are reported.
    #[serde(default)]
    pub backtrace: Vec<DiagnosticFrame>,
    pub dependencies: DiagnosticDependencies,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<DiagnosticSymbol>,
    pub package_id: Option<String>,
    pub target: Option<String>,
    pub rendered: Option<String>,
}

impl Diagnostic {
    pub(super) fn new(
        stage: Stage,
        language: DiagnosticLanguage,
        compiler: &str,
        severity: &str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage, language, compiler: compiler.into(), severity: severity.into(), message: message.into(),
            code: None, file: None, line: None, column: None,
            locations: Vec::new(), children: Vec::new(), backtrace: Vec::new(),
            dependencies: Default::default(), symbols: Vec::new(),
            package_id: None, target: None, rendered: None,
        }
    }
}
