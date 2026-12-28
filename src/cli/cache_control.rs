// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::progress;
use crate::BuildSystem;
use std::path::Path;

pub(super) fn invalidate_cache(project: &Path) {
    if let Err(err) = crate::cache::invalidate(project) {
        progress::emit(format_args!("Cannot invalidate validation cache: {err}"));
    }
}

pub(super) fn invalidate_selected_cache(project: &Path, system: BuildSystem, target: &Path) {
    if let Err(err) = crate::cache::invalidate_target(project, system, target) {
        progress::emit(format_args!(
            "Cannot invalidate selected validation cache: {err}"
        ));
    }
}
