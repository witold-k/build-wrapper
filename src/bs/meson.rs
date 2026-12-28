// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::backend::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec, MesonTarget};
use std::path::{Path, PathBuf};

pub(super) struct Meson;

impl Backend for Meson {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("meson.build").is_file()
    }

    fn default_target_dir(&self) -> &'static str {
        "build"
    }

    fn commands(&self, _project: &Path, target: &Path) -> BuildCommands {
        let t = target.to_string_lossy().into_owned();
        BuildCommands {
            setup: Some(CommandSpec::new("meson").args(["setup".to_owned(), t.clone()])),
            build: Some(CommandSpec::new("meson").args([
                "compile".to_owned(),
                "-C".to_owned(),
                t.clone(),
            ])),
            lint: Some(CommandSpec {
                when_meson_target: Some(MesonTarget {
                    introspection: target.join("meson-info/intro-targets.json"),
                    name: "lint".to_owned(),
                }),
                ..CommandSpec::new("meson").args(["compile", "-C", &t, "lint"])
            }),
            test: Some(CommandSpec {
                when_meson_tests: Some(target.join("meson-info/intro-tests.json")),
                ..CommandSpec::new("meson").args([
                    "test".to_owned(),
                    "-C".to_owned(),
                    t,
                    "--no-rebuild".to_owned(),
                    "--print-errorlogs".to_owned(),
                ])
            }),
        }
    }

    fn setup_marker(&self, target: &Path) -> Option<PathBuf> {
        Some(target.join("meson-private").join("coredata.dat"))
    }

    fn release_install(
        &self,
        _config: &BuildConfig,
        target: &Path,
        target_arg: &str,
        commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        let setup = commands.setup.as_mut().unwrap();
        setup.args.push("--buildtype=release".into());
        if target.join("meson-private/coredata.dat").is_file() {
            setup.args.push("--reconfigure".into());
        }
        Some(CommandSpec::new("meson").args(["install", "-C", target_arg, "--no-rebuild"]))
    }

    fn clean_command(
        &self,
        _project: &Path,
        target: &Path,
        target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(target
            .join("meson-private/coredata.dat")
            .is_file()
            .then(|| CommandSpec::new("meson").args(["compile", "-C", target_arg, "--clean"])))
    }

    fn clean_needs_configured_dir(&self) -> bool {
        true
    }
}
