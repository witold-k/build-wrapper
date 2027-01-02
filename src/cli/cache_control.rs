// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::progress;
use crate::{BuildSystem, ExecutionEnvironment};
use std::path::{Path, PathBuf};

/// Requested receipt policy. Bypassing the wrapper never disables the
/// underlying build system's own incremental build behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CachePolicy {
    Reuse,
    Refresh,
    Disabled,
}

impl CachePolicy {
    pub(super) fn from_flags(force: bool, no_cache: bool) -> Self {
        if no_cache { Self::Disabled } else if force { Self::Refresh } else { Self::Reuse }
    }

    pub(super) fn validation(self, target: Option<CacheTarget>, relocated: bool,
        environment: &ExecutionEnvironment, configure_only: bool) -> Option<ValidationPlan> {
        if self == Self::Disabled || environment.is_container() || configure_only { return None; }
        target.filter(|target| target.system.supports_validation_cache()).map(|target| ValidationPlan { target, refresh: relocated || self == Self::Refresh })
    }
}

/// A selected native receipt; impossible to have a cache path without its backend.
pub(super) struct CacheTarget {
    pub(super) system: BuildSystem,
    pub(super) path: PathBuf,
}

pub(super) struct ValidationPlan {
    pub(super) target: CacheTarget,
    pub(super) refresh: bool,
}

enum Scope<'a> {
    Project,
    Selected(BuildSystem, &'a Path),
}

fn invalidate(project: &Path, scope: Scope<'_>, strict: bool) -> Result<(), String> {
    let (result, message, warning) = match scope {
        Scope::Project => (crate::cache::invalidate(project),
            "cannot invalidate validation cache", "Cannot invalidate validation cache"),
        Scope::Selected(system, target) => (crate::cache::invalidate_target(project, system, target),
            "cannot invalidate selected validation receipt", "Cannot invalidate selected validation cache"),
    };
    match result {
        Ok(()) => Ok(()),
        Err(err) if strict => Err(format!("{message}: {err}")),
        Err(err) => { progress::emit(format_args!("{warning}: {err}")); Ok(()) }
    }
}

pub(super) fn invalidate_cache(project: &Path) {
    let _ = invalidate(project, Scope::Project, false);
}

pub(super) fn invalidate_selected_cache(project: &Path, system: BuildSystem, target: &Path) {
    let _ = invalidate(project, Scope::Selected(system, target), false);
}

/// Containers must not retain an old host receipt when a mutation is about
/// to run. Native best-effort invalidation keeps its established semantics.
pub(super) fn invalidate_for_environment(project: &Path, selected: Option<(BuildSystem, &Path)>,
    environment: &ExecutionEnvironment) -> Result<(), String> {
    let scope = selected.map_or(Scope::Project, |(system, target)| Scope::Selected(system, target));
    invalidate(project, scope, environment.is_container())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_overrides_refresh_and_relocation() {
        let target = || Some(CacheTarget { system: BuildSystem::Cargo, path: "target".into() });
        let environment = ExecutionEnvironment::Native;
        assert_eq!(CachePolicy::from_flags(true, true), CachePolicy::Disabled);
        assert!(CachePolicy::Disabled.validation(target(), true, &environment, false).is_none());
        assert!(CachePolicy::Reuse.validation(target(), false, &environment, true).is_none());
        assert!(CachePolicy::Refresh.validation(None, false, &environment, false).is_none());
        assert!(CachePolicy::Reuse.validation(target(), true, &environment, false).unwrap().refresh);
        assert!(CachePolicy::Refresh.validation(target(), false, &environment, false).unwrap().refresh);
        assert!(!CachePolicy::Reuse.validation(target(), false, &environment, false).unwrap().refresh);
    }
}
