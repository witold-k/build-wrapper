// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::Stage;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticLanguage {
    Rust,
    C,
    Cpp,
    Java,
}

/// The granularity of dependency evidence, not the diagnostic location.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyScope {
    #[default]
    Unavailable,
    File,
    CompilationUnit,
}

/// All entries are absolute paths. Empty and incomplete does not mean that
/// the source has no dependencies.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiagnosticDependencies {
    pub scope: DependencyScope,
    pub complete: bool,
    pub direct: Vec<PathBuf>,
    pub transitive: Vec<PathBuf>,
}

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
    pub package_id: Option<String>,
    pub target: Option<String>,
    pub rendered: Option<String>,
}
