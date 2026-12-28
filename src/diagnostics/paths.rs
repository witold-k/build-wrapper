// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use std::path::{Path, PathBuf};

/// Cargo reports the package manifest even for workspace and external
/// dependency diagnostics. Prefer its directory to the wrapper's cwd.
/// A workspace-relative path may instead resolve under an ancestor manifest.
/// Don't invent an absolute path for unresolved relative or virtual names.
pub(super) fn resolve(
    reported: &str,
    cwd: &Path,
    manifest: Option<&Path>,
    target: Option<&Path>,
) -> Option<PathBuf> {
    if reported.is_empty() || reported.starts_with('<') {
        return None;
    }
    let path = Path::new(reported);
    if path.is_absolute() {
        return Some(path.canonicalize().unwrap_or_else(|_| path.to_owned()));
    }
    let package = manifest
        .filter(|manifest| manifest.is_absolute())
        .and_then(Path::parent);
    if let Some(package) = package
        && let Ok(file) = package.join(path).canonicalize()
        && file.is_file()
    {
        return Some(file);
    }
    // A target's absolute source path is direct evidence when it matches
    // the reported workspace-relative name.
    if let Some(target) = target
        && target.is_absolute()
        && target.ends_with(path)
        && let Ok(file) = target.canonicalize()
        && file.is_file()
    {
        return Some(file);
    }
    let mut candidates = Vec::new();
    for root in package.into_iter().chain(std::iter::once(cwd)) {
        for ancestor in root.ancestors() {
            if ancestor != root && !ancestor.join("Cargo.toml").is_file() {
                continue;
            }
            if let Ok(file) = ancestor.join(path).canonicalize()
                && file.is_file()
                && !candidates.contains(&file)
            {
                candidates.push(file);
            }
        }
    }
    if candidates.len() == 1 {
        candidates.pop()
    } else {
        None
    }
}
