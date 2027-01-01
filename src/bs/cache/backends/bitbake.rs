// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! BitBake output path resolution.

use super::super::Fallible;
use std::fs;
use std::path::{Path, PathBuf};

pub(in crate::bs::cache) fn bitbake_output(project: &Path) -> Fallible<PathBuf> {
    for name in ["conf/local.conf", "conf/bitbake.conf"] {
        let path = project.join(name);
        if !path.is_file() {
            continue;
        }
        for line in fs::read_to_string(path)?.lines().rev() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().trim_end_matches(['?', ':', '+', '.']).trim();
            if key != "TMPDIR" {
                continue;
            }
            let value = value
                .trim()
                .trim_matches('"')
                .replace("${TOPDIR}", &project.to_string_lossy());
            if value.is_empty() || value.contains("${") || value.contains('"') {
                return Err("dynamic BitBake TMPDIR cannot be fingerprinted".into());
            }
            return Ok(project.join(value));
        }
    }
    Ok(project.join("tmp"))
}
