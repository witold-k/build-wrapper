// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::backend::Backend;
use crate::{BuildCommands, CommandSpec};
use std::path::Path;

pub(super) struct Maven;

impl Backend for Maven {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("pom.xml").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "target"
    }

    fn commands(&self, _project: &Path, _target: &Path) -> BuildCommands {
        BuildCommands {
            // Maven's output directory comes from the POM and is not
            // reliably overridden using -DoutputDirectory.
            build: Some(CommandSpec::new("mvn").args(["-DskipTests", "package"])),
            test: Some(CommandSpec::new("mvn").args(["test"])),
            ..Default::default()
        }
    }

    fn clean_command(
        &self,
        _project: &Path,
        _target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(Some(CommandSpec::new("mvn").args(["clean"])))
    }
}
