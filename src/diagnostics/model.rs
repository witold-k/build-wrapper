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
    pub dependencies: DiagnosticDependencies,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<DiagnosticSymbol>,
    pub package_id: Option<String>,
    pub target: Option<String>,
    pub rendered: Option<String>,
}
