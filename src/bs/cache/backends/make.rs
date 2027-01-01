// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Make ignored-file output candidates.

use super::super::{CACHE_DIR, Fallible};
use crate::{CommandSpec, process};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Git-ignored, untracked files are only *candidates* for Make outputs.
/// Pre-existing ignored files remain inputs unless a prior successful run
/// recorded their creation. This must not hide an ignored local configuration.
pub(in crate::bs::cache) fn make_ignored_files(project: &Path, target: &Path) -> Fallible<BTreeSet<PathBuf>> {
    if !project.ancestors().any(|dir| dir.join(".git").exists()) {
        return Ok(BTreeSet::new());
    }
    let output = process::execute(
        &CommandSpec::new("git").args([
            "ls-files", "--others", "--ignored", "--exclude-standard", "-z", "--", ".",
        ]),
        project,
    )?;
    if !output.status.success() {
        return Err("cannot inventory ignored Make files".into());
    }
    let mut files = BTreeSet::new();
    for entry in output.stdout.split(|byte| *byte == 0).filter(|entry| !entry.is_empty()) {
        let path = PathBuf::from(std::str::from_utf8(entry)?);
        if path.components().any(|part| {
            !matches!(part, std::path::Component::Normal(name)
                if !matches!(name.to_str(), Some(".git" | ".pixi" | CACHE_DIR)))
        }) {
            continue;
        }
        let absolute = project.join(&path);
        if !absolute.starts_with(target)
            && fs::symlink_metadata(&absolute).is_ok_and(|meta| !meta.is_dir())
        {
            files.insert(path);
        }
    }
    Ok(files)
}
