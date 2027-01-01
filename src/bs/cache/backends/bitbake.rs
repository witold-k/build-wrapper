// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Literal layer and output exclusion evidence for BitBake.

use super::super::Fallible;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub(in crate::bs::cache) fn source_roots(project: &Path, roots: &mut BTreeSet<PathBuf>, excluded: &mut Vec<PathBuf>) -> Fallible<()> {
    // Layer paths are provided by the initialized configuration. The
    // usual build caches are output, not source.
    for path in [
        "cache",
        "sstate-cache",
        "downloads",
        "bitbake.sock",
        "bitbake.lock",
        "bitbake-cookerdaemon.log",
        "bitbake-server.log",
    ] {
        excluded.push(project.join(path));
    }
    let text = fs::read_to_string(project.join("conf/bblayers.conf"))?;
    // Resolve simple literal layer paths; dynamic expressions are
    // not reliably enumerable without running BitBake itself.
    for part in text.split_whitespace() {
        let value = part.trim_matches(|c| matches!(c, '"' | '\'' | '\\'));
        if value.starts_with('/') || value.starts_with("../") || value.starts_with("./") {
            let path = project.join(value);
            if !path.is_dir() {
                return Err("unresolved literal BitBake layer path".into());
            }
            roots.insert(path.canonicalize()?);
        } else if value.contains("${") && !value.contains("${TOPDIR}") {
            return Err("dynamic BitBake layer path".into());
        } else if value.starts_with("${TOPDIR}") {
            let path = value.replace("${TOPDIR}", &project.to_string_lossy());
            if Path::new(&path).is_dir() {
                roots.insert(PathBuf::from(path).canonicalize()?);
            } else {
                return Err("unresolved BitBake layer".into());
            }
        }
    }
    Ok(())
}
