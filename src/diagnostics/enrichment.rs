// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Shared, read-only enrichment from the resolver, never another build command.
use super::{Diagnostic, DiagnosticDependencies, DiagnosticLanguage};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use symbol_to_source_resolver::{cargo_rust::RustSourceRoot, source_inventory::SourceInventory};

/// One stage's observed discovery inputs. Native parsers share the same lazy
/// inventory. Cargo has separate evidence (stdout and reported crate roots);
/// do not let its roots change C/C++ or Java path ambiguity, or stderr change
/// Rust dependency/symbol lookup. Reuse the native inventory when inputs match.
pub(super) struct Inventories<'a> {
    cwd: &'a Path,
    args: &'a [String],
    stdout: &'a str,
    stderr: &'a str,
    native: OnceCell<SourceInventory>,
}

impl<'a> Inventories<'a> {
    pub(super) fn new(cwd: &'a Path, args: &'a [String], stdout: &'a str, stderr: &'a str) -> Self {
        Self { cwd, args, stdout, stderr, native: OnceCell::new() }
    }

    pub(super) fn native(&self) -> &SourceInventory {
        self.native.get_or_init(|| SourceInventory::discover(self.cwd, self.args, self.stdout, self.stderr))
    }

    /// Called once by the Cargo parser after it has extracted all crate roots.
    pub(super) fn with_rust<T>(&self, roots: &[RustSourceRoot], use_inventory: impl FnOnce(&SourceInventory) -> T) -> T {
        if roots.is_empty() && self.stderr.is_empty() {
            use_inventory(self.native())
        } else {
            use_inventory(&SourceInventory::discover_with_rust_roots(self.cwd, self.args, self.stdout, "", roots))
        }
    }
}

pub(super) fn assign_dependencies(
    diagnostics: &mut [Diagnostic],
    units: Vec<Option<PathBuf>>,
    dependencies: &BTreeMap<PathBuf, DiagnosticDependencies>,
) {
    for (diagnostic, unit) in diagnostics.iter_mut().zip(units) {
        if let Some(dependencies) = unit.as_ref().and_then(|unit| dependencies.get(unit)) {
            diagnostic.dependencies = dependencies.clone();
        }
    }
}

/// Parsers provide the language-specific symbol names. The resolver owns
/// candidate discovery, and candidates never replace reported locations.
pub(super) fn resolve_symbols(
    inventory: &SourceInventory,
    language: DiagnosticLanguage,
    diagnostics: &mut [Diagnostic],
    roots: Vec<RustSourceRoot>,
) {
    let names: BTreeSet<_> = diagnostics.iter().flat_map(|d| d.symbols.iter().map(|symbol| symbol.name.clone())).collect();
    if names.is_empty() { return; }
    let preferred = diagnostics.iter().flat_map(|d| d.file.iter().chain(&d.dependencies.transitive))
        .cloned().chain(roots.iter().map(|root| root.path.clone())).collect();
    let matches = inventory.resolve_symbols(language, preferred, &names, roots);
    for symbol in diagnostics.iter_mut().flat_map(|d| &mut d.symbols) {
        symbol.candidate_files = matches.get(&symbol.name).cloned().unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_inventory_is_lazy_and_reused_for_identical_inputs() {
        let inventories = Inventories::new(Path::new("."), &[], "", "");
        assert!(inventories.native.get().is_none());
        let first = inventories.native();
        assert!(std::ptr::eq(first, inventories.native()));
        inventories.with_rust(&[], |rust| assert!(std::ptr::eq(first, rust)));
    }

    #[test]
    fn differing_rust_roots_and_stderr_do_not_change_native_evidence() {
        let cwd = std::env::temp_dir().join(format!("build-wrapper-inventory-{}", std::process::id()));
        let crate_dir = cwd.join("crate");
        let external = cwd.join("external");
        std::fs::create_dir_all(&crate_dir).unwrap();
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(cwd.join("duplicate.hpp"), "").unwrap();
        std::fs::write(crate_dir.join("duplicate.hpp"), "").unwrap();
        std::fs::write(external.join("stderr_only.hpp"), "").unwrap();
        let stderr = format!("make: Entering directory '{}'", external.display());
        let inventories = Inventories::new(&cwd, &[], "", &stderr);
        let native = inventories.native();
        let roots = vec![RustSourceRoot { path: crate_dir.join("lib.rs"), crate_name: "example".into() }];
        assert_eq!(native.resolve("duplicate.hpp"), Some(cwd.join("duplicate.hpp").canonicalize().unwrap()));
        assert!(native.resolve("stderr_only.hpp").is_some());
        inventories.with_rust(&roots, |rust| {
            assert!(!std::ptr::eq(native, rust));
            assert!(rust.resolve("duplicate.hpp").is_none());
            assert!(rust.resolve("stderr_only.hpp").is_none());
        });
        std::fs::remove_dir_all(&cwd).unwrap();
    }

}
