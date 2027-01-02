// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::process::OutputMode;
use crate::{
    BuildSystem, CommandSpec, ExecutionEnvironment, Stage, StageResult, StageStatus, process,
};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// Validate before running a native clean command as well as before removing
/// the directory. Never follow symlinks to an output tree.
pub(super) fn validate_target(project: &Path, target: &Path) -> Result<PathBuf, String> {
    validate_target_inner(project, target, false)
}

/// The relocation caller has independently verified Meson's configuration
/// and the selected project-local output. A project may itself live under a
/// shared Cargo target directory (for example an integration-test fixture).
/// Do not extend this exception to explicit clean, cache directories, sibling
/// projects, or any protected directory within the selected project.
pub(super) fn validate_relocated_target(project: &Path, target: &Path) -> Result<PathBuf, String> {
    validate_target_inner(project, target, true)
}

fn validate_target_inner(
    project: &Path,
    target: &Path,
    relocation: bool,
) -> Result<PathBuf, String> {
    let path = project.join(target);
    let relocation_local = relocation
        && path.strip_prefix(project).is_ok_and(|relative| {
            !relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
        });
    if !path.is_absolute() {
        return Err("clean requires an absolute project or target path".into());
    }
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                // Cargo metadata can return a legitimate external target like
                // /workspace/project/../target. Only unwind a real directory
                // already checked above (never a symlink or missing prefix).
                if !resolved.is_dir() || !resolved.pop() {
                    return Err(format!(
                        "unresolved parent in clean target: {}",
                        path.display()
                    ));
                }
            }
            Component::Normal(name) => {
                // Only an ancestor of an actual project nested strictly
                // inside .cargo/target qualifies. The candidate must be a
                // traversal-free descendant of that same project. All
                // components, including the exception, are still checked
                // below for real directories (never symlinks).
                let cargo_target_ancestor = relocation_local
                    && name == ".cargo"
                    && project
                        .strip_prefix(resolved.join(name).join("target"))
                        .is_ok_and(|relative| {
                            !relative.as_os_str().is_empty()
                                && relative
                                    .components()
                                    .all(|c| matches!(c, Component::Normal(_)))
                        });
                if !cargo_target_ancestor
                    && matches!(
                        name.to_str(),
                        Some(".git" | ".hg" | ".svn" | ".bzr" | ".pijul" | ".pixi" | ".cargo")
                    )
                {
                    return Err(format!("protected clean target: {}", path.display()));
                }
                resolved.push(name);
                match fs::symlink_metadata(&resolved) {
                    Ok(metadata) if !metadata.is_dir() => {
                        return Err(format!(
                            "clean target is not a real directory: {}",
                            resolved.display()
                        ));
                    }
                    Ok(_) => {}
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(format!("cannot inspect {}: {err}", resolved.display()));
                    }
                }
            }
            _ => resolved.push(component.as_os_str()),
        }
    }
    let home = std::env::var_os("HOME").and_then(|p| PathBuf::from(p).canonicalize().ok());
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    let source_subdirectory = resolved.strip_prefix(project).ok().is_some_and(|p| {
        matches!(
            p.to_str(),
            Some("src" | "tests" | "include" | "examples" | "docs" | "lib" | "conf" | ".lake")
        )
    });
    if source_subdirectory
        || resolved
            .parent()
            .is_none_or(|parent| parent.parent().is_none())
        || resolved.file_name().is_some_and(|name| name == ".products")
        || project.starts_with(&resolved)
        || home.as_ref().is_some_and(|p| p.starts_with(&resolved))
        || cwd.as_ref().is_some_and(|p| p.starts_with(&resolved))
        || [
            ".git",
            ".hg",
            ".svn",
            ".bzr",
            ".pijul",
            "Cargo.toml",
            "go.mod",
            "go.work",
            "CMakeLists.txt",
            "meson.build",
            "conanfile.py",
            "conanfile.txt",
            "pom.xml",
            "lakefile.lean",
            "lakefile.toml",
            "Justfile",
            "pixi.toml",
            "configure",
            "configure.ac",
            "configure.in",
        ]
        .iter()
        .any(|marker| resolved.join(marker).exists())
        || (super::backends::make::makefile(&resolved).is_some()
            && !resolved.join("CMakeCache.txt").is_file()
            && !super::backends::autotools::owns_build(project, &resolved))
        || BuildSystem::is_bitbake_build_dir(&resolved)
    {
        return Err(format!(
            "refusing to clean source or protected directory: {}",
            resolved.display()
        ));
    }
    // A configured output path must not encompass version-controlled sources.
    if let Some(root) = resolved.ancestors().find(|dir| dir.join(".git").exists()) {
        let path = resolved.to_str().ok_or("clean target is not UTF-8")?;
        let command = CommandSpec::new("git").args([
            "--literal-pathspecs",
            "ls-files",
            "--cached",
            "--",
            path,
        ]);
        let output = process::execute(&command, root)
            .map_err(|err| format!("cannot verify tracked files in clean target: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "cannot verify tracked files in clean target: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        if !output.stdout.is_empty() {
            return Err(format!(
                "refusing to clean directory containing Git-tracked files: {}",
                resolved.display()
            ));
        }
    }
    Ok(resolved)
}

/// Wrapper-owned live progress during native clean and guarded output removal.
pub enum CleanProgress<'a> {
    Running,
    Removed(&'a Path),
}

fn remove_output(
    project: &Path,
    target: &Path,
    live: bool,
    result: &mut StageResult,
    observer: &mut impl FnMut(CleanProgress<'_>),
) {
    let removal =
        validate_target(project, target).and_then(|path| match fs::remove_dir_all(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("cannot remove {}: {err}", path.display())),
        });
    match removal {
        Ok(()) => {
            if live {
                observer(CleanProgress::Removed(target));
            } else {
                result.stderr.push_str(&format!("Cleaned output directory: {}\n", target.display()));
            }
        }
        Err(err) => {
            result.status = StageStatus::Failed;
            result.error = Some(err);
        }
    }
}

/// Remove the selected output directory before native clean, except when the
/// backend needs its configured build directory to execute the clean command.
/// BitBake is deliberately recipe-only: its build directory contains the
/// configuration needed to execute subsequent tasks.
pub fn clean(
    system: BuildSystem,
    project: &Path,
    target: &Path,
    recipes: &[String],
    environment: &ExecutionEnvironment,
    live: bool,
) -> Result<StageResult, String> {
    clean_with_output(
        system,
        project,
        target,
        recipes,
        environment,
        OutputMode::from_flags(!live, false),
    )
}

pub fn clean_with_output(
    system: BuildSystem,
    project: &Path,
    target: &Path,
    recipes: &[String],
    environment: &ExecutionEnvironment,
    mode: OutputMode,
) -> Result<StageResult, String> {
    crate::progress::init();
    clean_with_observer(
        system,
        project,
        target,
        recipes,
        environment,
        mode,
        |event| match event {
            CleanProgress::Running => crate::progress::emit(format_args!("Clean: Running")),
            CleanProgress::Removed(path) => {
                eprintln!("Cleaned output directory: {}", path.display())
            }
        },
    )
}

/// Execute clean with caller-controlled live progress. Captured output and
/// error reporting are unchanged; no progress callback runs in capture mode.
pub fn clean_with_observer(
    system: BuildSystem,
    project: &Path,
    target: &Path,
    recipes: &[String],
    environment: &ExecutionEnvironment,
    mode: OutputMode,
    mut observer: impl FnMut(CleanProgress<'_>),
) -> Result<StageResult, String> {
    let live = mode.is_live();
    let project = &project
        .canonicalize()
        .map_err(|err| format!("invalid project directory {}: {err}", project.display()))?;
    environment.validate_path(project)?;
    // Go has no wrapper-owned target directory: use native clean only.
    // Before host deletion, confirm the selected tree is actually shared.
    if environment.is_container() && system != BuildSystem::Go {
        if system == BuildSystem::Bitbake {
            let output = system.effective_output(project, target).map_err(|err| err.to_string())?;
            environment.validate_path(&output)?;
        } else {
            environment.validate_removal(&validate_target(project, target)?)?;
        }
    }
    crate::cache::invalidate(project)
        .map_err(|err| format!("cannot invalidate validation cache: {err}"))?;
    let target = if matches!(system, BuildSystem::Bitbake | BuildSystem::Go) {
        None
    } else {
        Some(validate_target(project, target)?)
    };
    crate::cache::invalidate_target(project, system, target.as_deref().unwrap_or(project))
        .map_err(|err| format!("cannot invalidate selected validation cache: {err}"))?;
    let command = if system == BuildSystem::Go {
        system.backend().clean_command(project, project, ".")?
    } else if let Some(target) = &target {
        let t = target.to_str().ok_or("clean target is not UTF-8")?;
        system.backend().clean_command(project, target, t)?
    } else {
        Some(super::backends::bitbake::clean_recipes(project, recipes)?)
    };
    let needs_configuration = command.is_some() && system.backend().clean_needs_configured_dir();
    let command = command
        .map(|cmd| environment.wrap_command(cmd))
        .transpose()?;
    let started = Instant::now();
    if live {
        observer(CleanProgress::Running);
    }
    let mut result = StageResult::empty(Stage::Clean, StageStatus::Succeeded);
    if !needs_configuration && let Some(target) = &target {
        remove_output(project, target, live, &mut result, &mut observer);
    }
    if result.succeeded()
        && let Some(command) = command
    {
        let mut native = process::execute_stage_with_output(Stage::Clean, &command, project, mode);
        native.stderr.insert_str(0, &result.stderr);
        result = native;
    }
    // CMake/Meson need their configured directory until native clean succeeds.
    // Also remove any directory recreated by a successful independent clean.
    if result.succeeded()
        && let Some(target) = &target
        && (needs_configuration || target.exists())
    {
        remove_output(project, target, live, &mut result, &mut observer);
    }
    result.duration_ms = started.elapsed().as_millis();
    Ok(result)
}
