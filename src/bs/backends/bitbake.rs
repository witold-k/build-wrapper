// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, CommandSpec};
use std::fs;
use std::path::{Path, PathBuf};

pub(in crate::bs) struct Bitbake;

impl Backend for Bitbake {
    fn detect(&self, dir: &Path) -> bool {
        is_build_dir(dir)
    }

    fn default_target_dir(&self) -> &'static str {
        "."
    }

    fn commands(&self, _project: &Path, _target: &Path) -> BuildCommands {
        BuildCommands::default()
    }
}

pub(in crate::bs) fn is_build_dir(dir: &Path) -> bool {
    dir.join("conf/bblayers.conf").is_file() && dir.join("conf/local.conf").is_file()
}

pub(in crate::bs) fn commands_with_config(config: &BuildConfig) -> Result<BuildCommands, String> {
    if !is_build_dir(&config.project_dir) {
        return Err("BitBake requires an initialized build directory (conf/local.conf and conf/bblayers.conf); source oe-init-build-env first".into());
    }
    if config.target_dir != Path::new(".") && config.target_dir != config.project_dir {
        return Err(
            "BitBake uses its initialized build directory; --target cannot relocate it".into(),
        );
    }
    if !config.setup_args.is_empty() {
        return Err(
            "BitBake has no built-in setup command; use --commands for custom setup".into(),
        );
    }
    if config.build_targets.is_empty()
        || config
            .build_targets
            .iter()
            .any(|t| t.trim().is_empty() || t.starts_with('-'))
    {
        return Err("BitBake requires at least one valid --recipe RECIPE (or image)".into());
    }
    if config
        .test_task
        .as_ref()
        .is_some_and(|t| t.trim().is_empty() || t.starts_with('-'))
    {
        return Err("invalid BitBake test task".into());
    }
    let test = config.test_task.as_ref().map(|task| {
        CommandSpec::new("bitbake")
            .args(["-c", task.as_str()])
            .args(config.build_targets.clone())
    });
    Ok(BuildCommands {
        build: Some(CommandSpec::new("bitbake").args(config.build_targets.clone())),
        test,
        ..Default::default()
    })
}

pub(in crate::bs) fn clean_recipes(project: &Path, recipes: &[String]) -> Result<CommandSpec, String> {
    if !is_build_dir(project)
        || recipes.is_empty()
        || recipes
            .iter()
            .any(|r| r.trim().is_empty() || r.starts_with('-'))
    {
        return Err(
            "BitBake clean requires an initialized build directory and --recipe RECIPE".into(),
        );
    }
    Ok(CommandSpec::new("bitbake")
        .args(["-c", "clean"])
        .args(recipes.to_vec()))
}

/// Resolve the configured local output without invoking BitBake.
pub(in crate::bs) fn output_dir(project: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
    for name in ["conf/local.conf", "conf/bitbake.conf"] {
        let path = project.join(name);
        if !path.is_file() {
            continue;
        }
        for line in fs::read_to_string(path)?.lines().rev() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().trim_end_matches(['?', ':', '+', '.']).trim();
            if key != "TMPDIR" {
                continue;
            }
            let value = value
                .trim()
                .trim_matches('"')
                .replace("${TOPDIR}", &project.to_string_lossy());
            if value.is_empty() || value.contains("${") || value.contains('"') {
                return Err("dynamic BitBake TMPDIR cannot be fingerprinted".into());
            }
            return Ok(project.join(value));
        }
    }
    Ok(project.join("tmp"))
}
