// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Public stage-scoped report compatibility; parsing lives in the resolver.
use crate::Stage;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub use symbol_to_source_resolver::diagnostics::{
    DependencyScope, DiagnosticDependencies, DiagnosticFrame, DiagnosticFrameKind,
    DiagnosticLanguage, DiagnosticLocation, DiagnosticNote, DiagnosticSymbol,
};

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
    /// Discovery or indexing reached a safety bound; candidates may be partial.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enrichment_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<DiagnosticSymbol>,
    pub package_id: Option<String>,
    pub target: Option<String>,
    pub rendered: Option<String>,
}

impl Diagnostic {
    pub(super) fn from_resolver(
        stage: Stage,
        diagnostic: symbol_to_source_resolver::diagnostics::Diagnostic,
    ) -> Self {
        let symbol_to_source_resolver::diagnostics::Diagnostic {
            language,
            compiler,
            severity,
            code,
            message,
            file,
            line,
            column,
            locations,
            children,
            backtrace,
            dependencies,
            enrichment_truncated,
            symbols,
            package_id,
            target,
            rendered,
        } = diagnostic;
        Self {
            stage,
            language,
            compiler,
            severity,
            code,
            message,
            file,
            line,
            column,
            locations,
            children,
            backtrace,
            dependencies,
            enrichment_truncated,
            symbols,
            package_id,
            target,
            rendered,
        }
    }
}
