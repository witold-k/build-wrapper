// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2027 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec};
use std::path::Path;

pub(in crate::bs) struct Go;

impl Backend for Go {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("go.mod").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        // Go owns its build/module caches and command output placement.
        "."
    }

    fn commands(&self, _project: &Path, _target: &Path) -> BuildCommands {
        BuildCommands {
            build: Some(CommandSpec::new("go").args(["build", "./..."])),
            lint: Some(CommandSpec::new("go").args(["vet", "./..."])),
            test: Some(CommandSpec::new("go").args(["test", "./..."])),
            ..Default::default()
        }
    }

    fn install_builds(&self) -> bool {
        true
    }

    fn release_install(
        &self,
        _config: &BuildConfig,
        _target: &Path,
        _target_arg: &str,
        commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        commands.build = None;
        Some(CommandSpec::new("go").args(["install", "./..."]))
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        // Do not clear the user's shared GOCACHE, module cache or test cache.
        Ok(Some(CommandSpec::new("go").args(["clean", "./..."])))
    }
}
