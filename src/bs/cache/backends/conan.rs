// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Conan local cache scope and package evidence.

use super::super::{CacheDiagnostics, Fallible};
use super::super::fingerprint::InputDetails;
use super::super::environment::{Env, conan_home, program_path};
use super::super::inventory::{inventory_tree, optional_tree};
use crate::hash::Fingerprint as Hash;
use crate::{BltRunner, BuildSystem, CommandSpec, ExecutionEnvironment, process};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

pub(in crate::bs::cache) fn conan_storage(values: &Env) -> Fallible<PathBuf> {
    let home = conan_home(values)?;
    let config = home.join("global.conf");
    if config.is_file() {
        for line in fs::read_to_string(config)?.lines() {
            if let Some((key, value)) = line.split_once('=')
                && key.trim() == "core.cache:storage_path"
            {
                let path = PathBuf::from(value.trim());
                if !path.is_absolute() {
                    return Err("unresolved Conan storage path".into());
                }
                return Ok(path);
            }
        }
    }
    Ok(home.join("p"))
}

// Resolve the same local-only dependency graphs as the pipeline. Never
// enumerate the shared Conan storage or hash its global SQLite index.
#[derive(Deserialize)]
struct ConanScope {
    records: Vec<(String, String, PathBuf)>,
    installed: Option<PathBuf>,
}

pub(in crate::bs::cache) fn conan_inventory(
    hash: &mut Hash,
    root: &Path,
    runner: &BltRunner,
    environment: &ExecutionEnvironment,
    values: &Env,
    system: BuildSystem,
) -> Fallible<(usize, usize)> {
    let mut commands = Vec::new();
    let stages = if system == BuildSystem::Conan {
        vec![&runner.commands.setup, &runner.commands.build, &runner.install]
    } else {
        vec![&runner.prepare]
    };
    for command in stages.into_iter().flatten() {
        let args = if command.program == "conan" {
            &command.args[..]
        } else if matches!(environment, ExecutionEnvironment::Pixi { .. }) {
            let (program, start) = crate::environment::native_command(command);
            if program != "conan" || start == 0 {
                return Err("unrecognized Conan command".into());
            }
            &command.args[start..]
        } else {
            return Err("unrecognized Conan command".into());
        };
        if !command.env.is_empty() {
            return Err("custom Conan command environment".into());
        }
        commands.push(args);
    }
    if commands.is_empty() {
        return Err("missing Conan graph command".into());
    }
    // Pip/venv installations may use a different interpreter than PATH's
    // python3. Use the Conan entry point's Python shebang where available.
    let mut python = "python3".to_owned();
    if let Some(conan) = program_path("conan", &runner.project_dir, values) {
        use std::io::Read;
        let mut header = Vec::new();
        File::open(conan)?.take(1024).read_to_end(&mut header)?;
        if let Some(line) = header.split(|b| *b == b'\n').next()
            && let Ok(line) = std::str::from_utf8(line)
            && let Some(interpreter) = line.strip_prefix("#!")
            && let Some(path) = interpreter.split_whitespace().next()
            && Path::new(path).is_absolute()
            && Path::new(path).file_name().is_some_and(|name| name.to_string_lossy().starts_with("python"))
        {
            python = path.to_owned();
        }
    }
    let args = serde_json::to_string(&commands)?;
    let command = environment.wrap_command(CommandSpec::new(python).args([
        "-c", include_str!("conan_cache.py"), args.as_str(),
    ]))?;
    let result = process::execute(&command, &runner.project_dir)?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let reason = stderr.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("no diagnostic");
        return Err(format!("Conan graph probe failed ({}): {reason}", result.status).into());
    }
    let mut scope: ConanScope = serde_json::from_slice(&result.stdout)?;
    scope.records.sort_unstable();
    scope.records.dedup();
    let root = root.canonicalize()?;
    hash.path(&root);
    let mut files = 0;
    let mut installed_files = 0;
    let mut scanned = BTreeMap::new();
    let mut found_install = false;
    for (kind, reference, path) in scope.records {
        if reference.is_empty() || !path.is_absolute() || !path.starts_with(&root) {
            return Err("invalid Conan cache scope".into());
        }
        hash.bytes(kind.as_bytes());
        hash.bytes(reference.as_bytes());
        hash.path(&path);
        let count = if let Some(count) = scanned.get(&path) {
            *count
        } else {
            let count = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && path.canonicalize()?.starts_with(&root) => {
                    inventory_tree(hash, &path, &[], false, true)?
                }
                Err(err) if kind == "sources" && err.kind() == io::ErrorKind::NotFound => {
                    hash.bytes(b"absent");
                    0
                }
                _ => return Err(format!("missing or invalid scoped Conan directory {}", path.display()).into()),
            };
            files += count;
            scanned.insert(path.clone(), count);
            count
        };
        if kind == "package" && scope.installed.as_ref() == Some(&path) {
            found_install = true;
            installed_files = count;
        }
    }
    if system == BuildSystem::Conan && runner.install.is_some() && !found_install {
        return Err("missing exact exported Conan package".into());
    }
    Ok((files, installed_files))
}


pub(in crate::bs::cache) fn configuration(hash: &mut Hash, values: &Env, details: &mut InputDetails, diagnostics: CacheDiagnostics<'_>) -> Fallible<()> {
    let home = conan_home(values)?;
    hash.exact_configuration(|hash| -> Fallible<()> {
        for file in [
            "global.conf",
            "settings.yml",
            "settings_user.yml",
            "remotes.json",
        ] {
            hash.optional(&home.join(file), true)?;
        }
        optional_tree(hash, &home.join("profiles"), true)?;
        Ok(())
    })?;
    details.checkpoint(diagnostics.enabled, "Conan configuration and profiles", hash);
    // Extensions are executable inputs, not merely declarative data.
    optional_tree(hash, &home.join("extensions"), true)?;
    details.checkpoint(diagnostics.enabled, "Conan extensions", hash);
    Ok(())
}

pub(in crate::bs::cache) fn exclude_outputs(project: &Path, target: &Path, excluded: &mut Vec<PathBuf>) {
    // The default release build is nested inside the normal build
    // directory. Neither that sibling build nor Conan's standard
    // test_package output folders are source inputs.
    let build = project.join("build");
    if target.starts_with(&build) {
        excluded.push(build);
    }
    if project.join("test_package/conanfile.py").is_file() {
        excluded.push(project.join("test_package/build"));
        excluded.push(project.join("test_package/generators"));
    }
}

// projectsetup acquires its pinned source during the Conan build, so
// fingerprint its Git metadata as output evidence, not pre-build input.
// The ordinary tree inventory deliberately excludes .git; a commit with
// identical files (including a submodule gitlink) must still invalidate
// a receipt. The source folder is shared with release-install builds.
pub(in crate::bs::cache) fn native_source_revision(project: &Path, hash: &mut Hash) -> Fallible<()> {
    let source = project.join("build/projectsetup-source");
    if !source.join(".projectsetup-source-id").is_file() {
        return Ok(());
    }
    hash.file(&source.join(".projectsetup-source-id"), true)?;
    if source.join(".git").exists() {
        hash.bytes(b"projectsetup native Git source");
        for args in [
            &["rev-parse", "HEAD"][..],
            &["submodule", "status", "--recursive"][..],
        ] {
            let output =
                process::execute(&CommandSpec::new("git").args(args.iter().copied()), &source)?;
            if !output.status.success() {
                return Err("cannot identify projectsetup native Git source revision".into());
            }
            hash.bytes(&output.stdout);
        }
    }
    Ok(())
}
