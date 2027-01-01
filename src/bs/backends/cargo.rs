// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec, ExecutionEnvironment, process};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub(in crate::bs) struct Cargo;

impl Backend for Cargo {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("Cargo.toml").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "target"
    }

    fn commands(&self, _project: &Path, target: &Path) -> BuildCommands {
        let t = target.to_string_lossy().into_owned();
        BuildCommands {
            build: Some(CommandSpec::new("cargo").args([
                "build".to_owned(),
                "--target-dir".to_owned(),
                t.clone(),
            ])),
            lint: Some(CommandSpec::new("cargo").args([
                "clippy".to_owned(),
                "--target-dir".to_owned(),
                t.clone(),
            ])),
            test: Some(CommandSpec::new("cargo").args([
                "test".to_owned(),
                "--target-dir".to_owned(),
                t,
            ])),
            ..Default::default()
        }
    }

    fn resolve_default_target_dir(
        &self,
        project: &Path,
        environment: &ExecutionEnvironment,
    ) -> Result<PathBuf, String> {
        let command = environment.wrap_command(CommandSpec::new("cargo").args([
            "metadata",
            "--no-deps",
            "--format-version=1",
        ]))?;
        let output = process::execute(&command, project).map_err(|error| {
            format!(
                "cannot run cargo metadata in {}: {error}",
                project.display()
            )
        })?;
        if !output.status.success() {
            return Err(format!(
                "cargo metadata failed in {} ({}): {}",
                project.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim_end(),
            ));
        }
        #[derive(Deserialize)]
        struct Metadata {
            target_directory: PathBuf,
        }
        let metadata: Metadata = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("invalid cargo metadata in {}: {error}", project.display()))?;
        if !metadata.target_directory.is_absolute() {
            return Err(format!(
                "cargo metadata returned a non-absolute target_directory in {}",
                project.display()
            ));
        }
        Ok(metadata.target_directory)
    }

    fn install_builds(&self) -> bool {
        true
    }

    fn release_install(
        &self,
        _config: &BuildConfig,
        _target: &Path,
        target_arg: &str,
        commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        // Cargo install already builds the executable in release mode.
        // Validate first, then let install be the sole production build.
        commands.build = None;
        for cmd in [&mut commands.lint, &mut commands.test]
            .into_iter()
            .flatten()
        {
            cmd.args.push("--release".into());
        }
        Some(CommandSpec::new("cargo").args([
            "install",
            "--path",
            ".",
            "--target-dir",
            target_arg,
            "--profile",
            "release",
            "--locked",
        ]))
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(Some(CommandSpec::new("cargo").args([
            "clean",
            "--target-dir",
            target_arg,
        ])))
    }
}
