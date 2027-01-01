// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Pixi executable selection, manifest discovery and command wrapping.

use super::{EnvironmentMode, ExecutionEnvironment};
use crate::CommandSpec;
use std::path::Path;
use std::{env, fs};

/// Explicit override takes precedence over the standard user installation.
/// Do not search PATH or silently fall back if an explicit executable fails.
fn pixi_binary() -> Result<String, String> {
    match env::var("PIXI_BIN") {
        Ok(program) if !program.is_empty() => Ok(program),
        Ok(_) => Err("PIXI_BIN is empty".into()),
        Err(env::VarError::NotPresent) => {
            let home = env::var("HOME").map_err(|err| {
                format!("cannot resolve Pixi executable: HOME: {err}; set PIXI_BIN")
            })?;
            if home.is_empty() {
                return Err("cannot resolve Pixi executable: HOME is empty; set PIXI_BIN".into());
            }
            Ok(Path::new(&home)
                .join(".pixi/bin/pixi")
                .to_string_lossy()
                .into_owned())
        }
        Err(err) => Err(format!("invalid PIXI_BIN: {err}")),
    }
}

pub(super) fn resolve(
    project: &Path,
    mode: EnvironmentMode,
    name: Option<&str>,
) -> Result<ExecutionEnvironment, String> {
    let project = project
        .canonicalize()
        .map_err(|err| format!("cannot resolve project {}: {err}", project.display()))?;
    for dir in project.ancestors() {
        let pixi = dir.join("pixi.toml");
        let pyproject = dir.join("pyproject.toml");
        let manifest = if pixi.is_file() {
            Some(pixi)
        } else if pyproject.is_file() {
            let contents = fs::read_to_string(&pyproject)
                .map_err(|err| format!("cannot read {}: {err}", pyproject.display()))?;
            let toml: toml::Table = toml::from_str(&contents)
                .map_err(|err| format!("invalid {}: {err}", pyproject.display()))?;
            toml.get("tool")
                .and_then(|tool| tool.get("pixi"))
                .and_then(toml::Value::as_table)
                .map(|_| pyproject)
        } else {
            None
        };
        if let Some(manifest) = manifest {
            return Ok(ExecutionEnvironment::Pixi {
                manifest,
                name: name.map(str::to_owned),
            });
        }
    }
    if mode == EnvironmentMode::Pixi || name.is_some() {
        Err(format!("no Pixi manifest found for {}", project.display()))
    } else {
        Ok(ExecutionEnvironment::Native)
    }
}

pub(super) fn wrap_command(
    mut command: CommandSpec,
    manifest: &Path,
    name: Option<&str>,
) -> Result<CommandSpec, String> {
    let manifest = manifest
        .to_str()
        .ok_or("Pixi manifest path is not valid UTF-8")?;
    let program = pixi_binary()?;
    // Keep invalid empty executables invalid.
    if command.program.is_empty() {
        return Ok(command);
    }
    let mut args = vec![
        "run".into(),
        "--manifest-path".into(),
        manifest.into(),
        "--executable".into(),
    ];
    if let Some(name) = name {
        args.extend(["--environment".into(), name.into()]);
    }
    args.push("--".into());
    args.push(std::mem::replace(&mut command.program, program));
    args.append(&mut command.args);
    command.args = args;
    Ok(command)
}

/// Also accepts custom PIXI_BIN paths, as does wrap_command.
pub(super) fn native_program_index(args: &[String]) -> Option<usize> {
    if args.first().is_some_and(|arg| arg == "run")
        && args.get(1).is_some_and(|arg| arg == "--manifest-path")
        && args.get(3).is_some_and(|arg| arg == "--executable")
    {
        return args.iter().position(|arg| arg == "--").map(|index| index + 1);
    }
    None
}
