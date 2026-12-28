// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::backend::Backend;
use crate::{BuildCommands, CommandSpec};
use std::path::Path;

pub(super) struct Make;

impl Backend for Make {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("Makefile").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "build"
    }

    fn commands(&self, _project: &Path, _target: &Path) -> BuildCommands {
        BuildCommands {
            build: Some(CommandSpec::new("make")),
            ..Default::default()
        }
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(Some(CommandSpec::new("make").args(["clean"])))
    }
}
