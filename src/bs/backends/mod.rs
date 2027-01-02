// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Native build-system profiles and their shared dispatch interface.

pub(crate) mod autotools;
pub(super) mod bitbake;
pub(super) mod cargo;
pub(super) mod cmake;
pub(crate) mod conan;
pub(super) mod go;
pub(super) mod just;
pub(super) mod lake;
pub(crate) mod make;
pub(super) mod maven;
pub(super) mod meson;
pub(crate) mod meson_relocation;

use crate::{BuildCommands, BuildConfig, CommandSpec, ExecutionEnvironment, SetupMode};
use std::path::{Path, PathBuf};

/// Native build-system policy. BuildSystem owns selection and path normalization;
/// the individual implementations own their commands and backend-specific rules.
pub(crate) trait Backend {
    fn detect(&self, dir: &Path) -> bool;
    fn default_target_dir(&self) -> &'static str;
    fn commands(&self, project: &Path, target: &Path) -> BuildCommands;

    fn resolve_default_target_dir(
        &self,
        _project: &Path,
        _environment: &ExecutionEnvironment,
    ) -> Result<PathBuf, String> {
        Ok(PathBuf::from(self.default_target_dir()))
    }

    fn setup_marker(&self, _target: &Path) -> Option<PathBuf> {
        None
    }

    fn append_config_args(&self, commands: &mut BuildCommands, args: &[String]) {
        append_setup_args(commands, args);
    }

    fn release_install(
        &self,
        _config: &BuildConfig,
        _target: &Path,
        _target_arg: &str,
        _commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        None
    }

    /// Optional standalone test policy; the native backend owns test selection.
    fn standalone_test(&self, _config: &BuildConfig, test: Option<CommandSpec>) -> Result<Option<CommandSpec>, String> {
        Ok(test)
    }

    /// Backend-local output preparation before release-command selection.
    fn prepare_target(&self, _config: &BuildConfig, _setup_mode: &mut SetupMode, _configure_only: bool) -> Result<Option<CommandSpec>, String> {
        Ok(None)
    }

    /// Adjust native setup and optional dependency preparation after release selection.
    fn prepare_commands(&self, _config: &BuildConfig, _commands: &mut BuildCommands, _install: bool, _configure_only: bool, _setup_marker: Option<&Path>) -> Option<CommandSpec> {
        None
    }

    fn needs_conan_bootstrap(&self, _configure_only: bool, _has_prepare: bool) -> bool {
        false
    }

    fn install_builds(&self) -> bool {
        false
    }

    fn validate_pipeline(&self, _project: &Path) -> Result<(), String> {
        Ok(())
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(None)
    }

    fn clean_needs_configured_dir(&self) -> bool {
        false
    }
}

pub(super) fn append_setup_args(commands: &mut BuildCommands, args: &[String]) {
    if let Some(setup) = &mut commands.setup {
        setup.args.extend_from_slice(args);
    }
}
