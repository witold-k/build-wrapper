// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Native build-system profiles and their shared dispatch interface.

pub(crate) mod autotools;
pub(super) mod bitbake;
pub(super) mod cargo;
pub(super) mod cmake;
pub(crate) mod conan;
pub(super) mod just;
pub(super) mod lake;
pub(crate) mod make;
pub(super) mod maven;
pub(super) mod meson;
pub(crate) mod meson_relocation;

use crate::{BuildCommands, BuildConfig, CommandSpec, ExecutionEnvironment};
use std::path::{Path, PathBuf};

/// Native build-system policy. BuildSystem owns selection and path normalization;
/// the individual implementations own their commands and backend-specific rules.
pub(super) trait Backend {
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
