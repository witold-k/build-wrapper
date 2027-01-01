// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec};
use std::fs;
use std::path::Path;

pub(in crate::bs) struct Make;

pub(crate) fn makefile(dir: &Path) -> Option<std::path::PathBuf> {
    ["GNUmakefile", "makefile", "Makefile"]
        .into_iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

// Recognize literal rules only. Do not execute Make just to discover targets;
// dynamic targets/includes remain usable via explicit commands.
pub(crate) fn has_target(dir: &Path, name: &str) -> bool {
    let Some(source) = makefile(dir).and_then(|path| fs::read_to_string(path).ok()) else {
        return false;
    };
    source.lines().any(|line| {
        if line.starts_with('\t') {
            return false;
        }
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((targets, _)) = line.split_once(':') else {
            return false;
        };
        !targets.contains('=') && targets.split_whitespace().any(|target| target == name)
    })
}

pub(crate) fn staged_install(target: &Path, command: CommandSpec) -> CommandSpec {
    command.args([
        "install".to_owned(),
        format!("DESTDIR={}", target.join("stage").display()),
    ])
}

impl Backend for Make {
    fn detect(&self, dir: &Path) -> bool {
        makefile(dir).is_some()
    }

    fn default_target_dir(&self) -> &'static str {
        "build"
    }

    fn commands(&self, project: &Path, _target: &Path) -> BuildCommands {
        let test = ["check", "test"]
            .into_iter()
            .find(|name| has_target(project, name))
            .map(|name| CommandSpec::new("make").args([name]));
        BuildCommands {
            build: Some(CommandSpec::new("make")),
            test,
            ..Default::default()
        }
    }

    fn append_config_args(&self, commands: &mut BuildCommands, args: &[String]) {
        for command in [&mut commands.build, &mut commands.test]
            .into_iter()
            .flatten()
        {
            command.args.extend_from_slice(args);
        }
    }

    fn standalone_test(&self, _config: &BuildConfig, test: Option<CommandSpec>) -> Result<Option<CommandSpec>, String> {
        Ok(test.or_else(|| Some(CommandSpec::new("make").args(["test"]))))
    }

    fn release_install(
        &self,
        config: &BuildConfig,
        target: &Path,
        _target_arg: &str,
        _commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        Some(staged_install(
            target,
            CommandSpec::new("make").args(config.setup_args.clone()),
        ))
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
