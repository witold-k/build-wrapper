// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::backend::Backend;
use crate::{BuildCommands, CommandSpec};
use std::path::Path;

pub(super) struct Just;

impl Backend for Just {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("Justfile").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "target"
    }

    fn commands(&self, _project: &Path, _target: &Path) -> BuildCommands {
        BuildCommands {
            build: Some(CommandSpec::new("just").args(["build"])),
            ..Default::default()
        }
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(Some(CommandSpec::new("just").args(["clean"])))
    }
}
