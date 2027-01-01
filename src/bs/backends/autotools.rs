// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use super::make::{has_target, staged_install};
use crate::{BuildCommands, BuildConfig, CommandSpec, SetupMode};
use std::fs;
use std::path::{Path, PathBuf};

pub(in crate::bs) struct Autotools;

fn has_autoconf_input(project: &Path) -> bool {
    project.join("configure.ac").is_file() || project.join("configure.in").is_file()
}

/// Run autoreconf if configure is missing or its main Autoconf input is newer.
/// Generated Makefiles handle subsequent Makefile.am and macro dependencies.
pub(crate) fn needs_bootstrap(configure: &Path) -> bool {
    let Ok(updated) = fs::metadata(configure).and_then(|meta| meta.modified()) else {
        return true;
    };
    configure.parent().is_some_and(|source| {
        (source.join("Makefile.am").is_file() && !source.join("Makefile.in").is_file())
            || ["configure.ac", "configure.in"].iter().any(|name| {
                fs::metadata(source.join(name))
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|modified| modified > updated)
            })
    })
}

/// Bootstrap source checkouts that need configure. Keep the command
/// stable across cache checks; the runner evaluates the condition at execution.
pub(crate) fn bootstrap(project: &Path) -> Option<CommandSpec> {
    has_autoconf_input(project).then(|| CommandSpec {
        when_autoreconf_needed: Some(project.join("configure")),
        ..CommandSpec::new("autoreconf").args(["-fi"])
    })
}

pub(crate) fn owns_build(project: &Path, target: &Path) -> bool {
    let marker = target.join(".build-wrapper-autotools");
    fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file())
        && fs::read_to_string(marker).is_ok_and(|text| text == project.to_string_lossy())
}

pub(crate) fn prepare_target(project: &Path, target: &Path) -> Result<(), String> {
    let target = crate::bs::clean::validate_target(project, target)?;
    fs::create_dir_all(&target).map_err(|e| {
        format!(
            "cannot create Autotools build directory {}: {e}",
            target.display()
        )
    })?;
    if !owns_build(project, &target) {
        use std::io::Write;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target.join(".build-wrapper-autotools"))
            .and_then(|mut file| file.write_all(project.to_string_lossy().as_bytes()))
            .map_err(|e| {
                format!(
                    "cannot mark Autotools build directory {}: {e}",
                    target.display()
                )
            })?;
    }
    Ok(())
}

impl Backend for Autotools {
    fn detect(&self, dir: &Path) -> bool {
        dir.join("configure").is_file() || has_autoconf_input(dir)
    }

    fn default_target_dir(&self) -> &'static str {
        "build"
    }

    fn commands(&self, project: &Path, target: &Path) -> BuildCommands {
        BuildCommands {
            setup: Some(
                CommandSpec::new("sh")
                    .args([project.join("configure").to_string_lossy().into_owned()])
                    .cwd(target),
            ),
            build: Some(CommandSpec::new("make").cwd(target)),
            test: Some(CommandSpec {
                when_make_target: Some("check".into()),
                ..CommandSpec::new("make").args(["check"]).cwd(target)
            }),
            ..Default::default()
        }
    }

    fn setup_marker(&self, target: &Path) -> Option<PathBuf> {
        Some(target.join("config.status"))
    }

    fn standalone_test(&self, config: &BuildConfig, test: Option<CommandSpec>) -> Result<Option<CommandSpec>, String> {
        let target = config.project_dir.join(&config.target_dir);
        Ok(if has_target(&target, "check") {
            test
        } else if has_target(&target, "test") {
            Some(CommandSpec::new("make").args(["test"]).cwd(target))
        } else {
            test
        })
    }

    fn prepare_target(&self, config: &BuildConfig, setup_mode: &mut SetupMode, configure_only: bool) -> Result<Option<CommandSpec>, String> {
        prepare_target(&config.project_dir, &config.target_dir)?;
        if *setup_mode != SetupMode::Never || configure_only {
            // Reconfigure on a validation cache miss so flags/source changes
            // cannot reuse an obsolete configure invocation.
            *setup_mode = SetupMode::Always;
            Ok(bootstrap(&config.project_dir))
        } else {
            Ok(None)
        }
    }

    fn release_install(
        &self,
        _config: &BuildConfig,
        target: &Path,
        _target_arg: &str,
        _commands: &mut BuildCommands,
    ) -> Option<CommandSpec> {
        Some(staged_install(target, CommandSpec::new("make").cwd(target)))
    }

    fn clean_command(
        &self,
        _project: &Path,
        target: &Path,
        _target_arg: &str,
    ) -> Result<Option<CommandSpec>, String> {
        Ok(has_target(target, "clean")
            .then(|| CommandSpec::new("make").args(["clean"]).cwd(target)))
    }

    fn clean_needs_configured_dir(&self) -> bool {
        true
    }
}
