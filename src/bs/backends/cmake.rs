// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec};
use std::path::{Path, PathBuf};

pub(in crate::bs) struct Cmake;

impl Backend for Cmake {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("CMakeLists.txt").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "build"
    }

    fn commands(&self, project: &Path, target: &Path) -> BuildCommands {
        let t = target.to_string_lossy().into_owned();
        let p = project.to_string_lossy().into_owned();
        BuildCommands {
            setup: Some(CommandSpec::new("cmake").args([
                "-S".to_owned(),
                p,
                "-B".to_owned(),
                t.clone(),
                "-G".to_owned(),
                "Ninja".to_owned(),
            ])),
            build: Some(CommandSpec::new("cmake").args(["--build".to_owned(), t.clone()])),
            test: Some(CommandSpec::new("ctest").args([
                "--test-dir".to_owned(),
                t,
                "--output-on-failure".to_owned(),
            ])),
            ..Default::default()
        }
    }

    fn setup_marker(&self, target: &Path) -> Option<PathBuf> {
        Some(target.join("CMakeCache.txt"))
    }

    fn standalone_test(&self, _config: &BuildConfig, test: Option<CommandSpec>) -> Result<Option<CommandSpec>, String> {
        Ok(test.map(require_tests))
    }

    fn release_install(
        &self,
        _config: &BuildConfig,
        _target: &Path,
        target_arg: &str,
        commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        commands
            .setup
            .as_mut()
            .unwrap()
            .args
            .push("-DCMAKE_BUILD_TYPE=Release".into());
        commands
            .build
            .as_mut()
            .unwrap()
            .args
            .extend(["--config".into(), "Release".into()]);
        commands
            .test
            .as_mut()
            .unwrap()
            .args
            .extend(["-C".into(), "Release".into()]);
        Some(CommandSpec::new("cmake").args(["--install", target_arg, "--config", "Release"]))
    }

    fn clean_command(
        &self,
        _project: &Path,
        target: &Path,
        target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(target
            .join("CMakeCache.txt")
            .is_file()
            .then(|| CommandSpec::new("cmake").args(["--build", target_arg, "--target", "clean"])))
    }

    fn clean_needs_configured_dir(&self) -> bool {
        true
    }
}

/// For explicit test-only requests, no tests is an error.
pub(super) fn require_tests(mut command: CommandSpec) -> CommandSpec {
    command.args.push("--no-tests=error".into());
    command
}
