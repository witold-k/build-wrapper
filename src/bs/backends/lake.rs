// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec};
use std::path::Path;

pub(in crate::bs) struct Lake;

impl Backend for Lake {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("lakefile.lean").is_file() || dir.join("lakefile.toml").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        ".lake/build"
    }

    fn commands(&self, _project: &Path, _target: &Path) -> BuildCommands {
        BuildCommands {
            build: Some(CommandSpec::new("lake").args(["build"])),
            ..Default::default()
        }
    }

    fn standalone_test(&self, _config: &BuildConfig, _test: Option<CommandSpec>) -> Result<Option<CommandSpec>, String> {
        Ok(Some(CommandSpec::new("lake").args(["test"])))
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(Some(CommandSpec::new("lake").args(["clean"])))
    }
}
