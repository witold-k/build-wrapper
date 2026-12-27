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
fn validate_target(project: &Path, target: &Path) -> Result<PathBuf, String> {
    let path = project.join(target);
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
                if matches!(
                    name.to_str(),
                    Some(".git" | ".hg" | ".svn" | ".bzr" | ".pijul" | ".pixi" | ".cargo")
                ) {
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
            "CMakeLists.txt",
            "meson.build",
            "conanfile.py",
            "conanfile.txt",
            "pom.xml",
            "lakefile.lean",
            "lakefile.toml",
            "Justfile",
            "pixi.toml",
        ]
        .iter()
        .any(|marker| resolved.join(marker).exists())
        || (resolved.join("Makefile").exists() && !resolved.join("CMakeCache.txt").is_file())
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

fn remove_output(project: &Path, target: &Path, live: bool, result: &mut StageResult) {
    let removal =
        validate_target(project, target).and_then(|path| match fs::remove_dir_all(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("cannot remove {}: {err}", path.display())),
        });
    match removal {
        Ok(()) => {
            let message = format!("Cleaned output directory: {}\n", target.display());
            if live {
                eprint!("{message}");
            } else {
                result.stderr.push_str(&message);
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
    let live = mode.is_live();
    let project = &project
        .canonicalize()
        .map_err(|err| format!("invalid project directory {}: {err}", project.display()))?;
    crate::cache::invalidate(project)
        .map_err(|err| format!("cannot invalidate validation cache: {err}"))?;
    let target = if system == BuildSystem::Bitbake {
        None
    } else {
        Some(validate_target(project, target)?)
    };
    crate::cache::invalidate_target(project, system, target.as_deref().unwrap_or(project))
        .map_err(|err| format!("cannot invalidate selected validation cache: {err}"))?;
    let command = if let Some(target) = &target {
        let t = target.to_str().ok_or("clean target is not UTF-8")?;
        match system {
            BuildSystem::Cargo => {
                Some(CommandSpec::new("cargo").args(["clean", "--target-dir", t]))
            }
            BuildSystem::Cmake if target.join("CMakeCache.txt").is_file() => {
                Some(CommandSpec::new("cmake").args(["--build", t, "--target", "clean"]))
            }
            BuildSystem::Meson if target.join("meson-private/coredata.dat").is_file() => {
                Some(CommandSpec::new("meson").args(["compile", "-C", t, "--clean"]))
            }
            BuildSystem::Conan if target.join("meson/meson-private/coredata.dat").is_file() => {
                let nested = validate_target(project, &target.join("meson"))?;
                let nested = nested.to_str().ok_or("Meson target is not UTF-8")?;
                Some(CommandSpec::new("meson").args(["compile", "-C", nested, "--clean"]))
            }
            BuildSystem::Make => Some(CommandSpec::new("make").args(["clean"])),
            BuildSystem::Just => Some(CommandSpec::new("just").args(["clean"])),
            BuildSystem::Maven => Some(CommandSpec::new("mvn").args(["clean"])),
            BuildSystem::Lake => Some(CommandSpec::new("lake").args(["clean"])),
            _ => None,
        }
    } else {
        if !BuildSystem::is_bitbake_build_dir(project)
            || recipes.is_empty()
            || recipes
                .iter()
                .any(|r| r.trim().is_empty() || r.starts_with('-'))
        {
            return Err(
                "BitBake clean requires an initialized build directory and --recipe RECIPE".into(),
            );
        }
        Some(
            CommandSpec::new("bitbake")
                .args(["-c", "clean"])
                .args(recipes.to_vec()),
        )
    };
    let needs_configuration = command.is_some()
        && matches!(
            system,
            BuildSystem::Cmake | BuildSystem::Meson | BuildSystem::Conan
        );
    let command = command
        .map(|cmd| environment.wrap_command(cmd))
        .transpose()?;
    let started = Instant::now();
    if live {
        crate::progress::emit(format_args!("Clean: Running"));
    }
    let mut result = StageResult {
        stage: Stage::Clean,
        status: StageStatus::Succeeded,
        command: None,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        duration_ms: 0,
        error: None,
    };
    if !needs_configuration && let Some(target) = &target {
        remove_output(project, target, live, &mut result);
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
        remove_output(project, target, live, &mut result);
    }
    result.duration_ms = started.elapsed().as_millis();
    Ok(result)
}
