// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::{BuildSystem, ExecutionEnvironment};
use std::path::{Path, PathBuf};
use std::{env, fs};

pub(crate) fn select_target(
    project: &Path,
    system: BuildSystem,
    explicit: Option<PathBuf>,
    isolated: bool,
    environment: &ExecutionEnvironment,
) -> Result<PathBuf, String> {
    let target = select_target_inner(project, system, explicit, isolated, environment)?;
    environment.validate_path(&project.join(&target))?;
    if environment.is_container() && system == BuildSystem::Bitbake {
        let output = system.effective_output(project, &target).map_err(|err| err.to_string())?;
        environment.validate_path(&output)?;
    }
    Ok(target)
}

/// Same release directory selection for execution and maintenance invalidation.
pub(crate) fn select_build_target(
    project: &Path, system: BuildSystem, explicit: Option<PathBuf>, isolated: bool,
    environment: &ExecutionEnvironment, install: bool,
) -> Result<PathBuf, String> {
    let is_explicit = explicit.is_some();
    let selected = select_target(project, system, explicit, isolated, environment)?;
    let target = system.release_target(selected.clone(), is_explicit, install);
    if target != selected {
        environment.validate_path(&project.join(&target))?;
    }
    Ok(target)
}

fn select_target_inner(
    project: &Path,
    system: BuildSystem,
    explicit: Option<PathBuf>,
    isolated: bool,
    environment: &ExecutionEnvironment,
) -> Result<PathBuf, String> {
    if let Some(target) = explicit {
        return Ok(target);
    }
    let supported = system.supports_isolation();
    if !supported && isolated {
        return Err(format!(
            "isolated build directory is not supported for {system:?}"
        ));
    }
    let candidate = env::var_os("HOME")
        .and_then(|home| PathBuf::from(home).canonicalize().ok())
        .and_then(|home| {
            let relative = project.strip_prefix(&home).ok()?;
            if relative.as_os_str().is_empty() || relative.starts_with(".products") {
                return None;
            }
            Some(home.join(".products").join(relative))
        });
    if let Some(path) = candidate.filter(|path| supported && (isolated || path.is_dir())) {
        return Ok(path);
    }
    if isolated {
        return Err(
            "isolated builds require a source directory below HOME, outside .products".to_owned(),
        );
    }
    system.resolve_default_target_dir(project, environment)
}

pub(crate) fn discover(root: &Path) -> Result<Vec<(PathBuf, BuildSystem)>, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("invalid recursive directory {}: {e}", root.display()))?;
    let mut pending = vec![root];
    let mut projects = Vec::new();
    while let Some(dir) = pending.pop() {
        // Yocto work trees contain generated projects and must be built with
        // explicit recipe selection rather than recursively as native projects.
        if BuildSystem::is_bitbake_build_dir(&dir) || dir.join("oe-init-build-env").is_file()
            || dir.join(".build-wrapper-autotools").is_file() {
            continue;
        }
        if let Some(system) = BuildSystem::detect(&dir) {
            projects.push((dir.clone(), system));
        }
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("cannot scan {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot scan {}: {e}", dir.display()))?;
            let kind = entry
                .file_type()
                .map_err(|e| format!("cannot inspect {}: {e}", entry.path().display()))?;
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(
                    ".products"
                        | ".git"
                        | ".svn"
                        | ".hg"
                        | ".bzr"
                        | ".pijul"
                        | ".lake"
                        | ".pixi"
                        | "target"
                        | "build"
                        | "node_modules"
                        | ".build-wrapper-cache"
                )
            ) {
                continue;
            }
            pending.push(entry.path());
        }
    }
    projects.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(projects)
}

#[cfg(test)]
mod isolated_tests {
    use super::*;

    #[test]
    fn explicit_target_takes_precedence() {
        let target = PathBuf::from("custom");
        assert_eq!(
            select_target(
                Path::new("/"),
                BuildSystem::Cargo,
                Some(target.clone()),
                false,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            target
        );
    }

    #[test]
    fn unsupported_isolation_is_rejected() {
        assert!(
            select_target(
                Path::new("/"),
                BuildSystem::Make,
                None,
                true,
                &ExecutionEnvironment::Native
            )
            .is_err()
        );
    }

    #[test]
    fn outside_home_uses_default_or_rejects_isolation() {
        assert_eq!(
            select_target(
                Path::new("/"),
                BuildSystem::Cmake,
                None,
                false,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            PathBuf::from("build")
        );
        assert!(
            select_target(
                Path::new("/"),
                BuildSystem::Cargo,
                None,
                true,
                &ExecutionEnvironment::Native
            )
            .is_err()
        );
    }

    #[test]
    fn isolated_path_is_mirrored_and_reused() {
        let Some(home) = env::var_os("HOME").and_then(|h| PathBuf::from(h).canonicalize().ok())
        else {
            return;
        };
        let relative = PathBuf::from(format!(
            "build-wrapper-isolation-test-{}",
            std::process::id()
        ))
        .join("nested/project");
        let project = home.join(&relative);
        let product = home.join(".products").join(&relative);
        assert_eq!(
            select_target(
                &project,
                BuildSystem::Cargo,
                None,
                true,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            product
        );
        assert_eq!(
            select_target(
                &project,
                BuildSystem::Cmake,
                None,
                false,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            PathBuf::from("build")
        );
        fs::create_dir_all(&product).unwrap();
        let actual = select_target(
            &project,
            BuildSystem::Cargo,
            None,
            false,
            &ExecutionEnvironment::Native,
        );
        fs::remove_dir_all(
            home.join(".products")
                .join(relative.components().next().unwrap().as_os_str()),
        )
        .unwrap();
        assert_eq!(actual.unwrap(), product);
    }
}
