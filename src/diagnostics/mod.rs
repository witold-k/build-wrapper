// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Structured compiler diagnostics, independent of the build backend.
//! Collected from the regular build output; never launches a compiler.

pub(crate) mod cargo;
mod model;
mod paths;

pub use model::{
    DependencyScope, Diagnostic, DiagnosticDependencies, DiagnosticLanguage, DiagnosticLocation,
    DiagnosticNote,
};
