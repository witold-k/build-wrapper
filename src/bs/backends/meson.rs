// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::Backend;
use crate::{BuildCommands, BuildConfig, BuildSystem, CommandSpec, MesonTarget};
use std::path::{Path, PathBuf};
use std::fs;

pub(in crate::bs) struct Meson;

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

    fn prepare_commands(&self, config: &BuildConfig, commands: &mut BuildCommands, install: bool, configure_only: bool, setup_marker: Option<&Path>) -> Option<CommandSpec> {
        let prepare = super::conan::conan_meson_prepare(&config.project_dir, BuildSystem::Meson, &config.target_dir)
            .map(|(mut prepare, native_file)| {
                if install {
                    prepare.args.extend(["-s:h".into(), "build_type=Release".into()]);
                }
                commands.setup.as_mut().expect("Meson always has setup").args.extend([
                    "--native-file".into(), native_file.to_string_lossy().into_owned(),
                ]);
                prepare
            });
        if configure_only && setup_marker.is_some_and(|marker| marker.is_file()) {
            let setup = commands.setup.as_mut().expect("Meson always has setup");
            if !setup.args.iter().any(|arg| arg == "--reconfigure" || arg == "--wipe") {
                setup.args.push("--reconfigure".into());
            }
        }
        prepare
    }

    fn needs_conan_bootstrap(&self, _configure_only: bool, has_prepare: bool) -> bool {
        has_prepare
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

/// Read existing generated inventories at execution time, after configuration.
pub(crate) fn command_enabled(project: &Path, cmd: &CommandSpec) -> Result<bool, String> {
        if let Some(inventory) = &cmd.when_meson_tests {
            let path = project.join(inventory);
            // If Conan did not configure a Meson build, no Meson test stage
            // exists. An existing but invalid inventory is an error.
            let contents = match fs::read(&path) {
                Ok(contents) => contents,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(err) => {
                    return Err(format!("cannot read Meson tests {}: {err}", path.display()));
                }
            };
            let tests: Vec<serde_json::Value> = serde_json::from_slice(&contents)
                .map_err(|err| format!("invalid Meson tests {}: {err}", path.display()))?;
            if tests.is_empty() {
                return Ok(false);
            }
        }
        let Some(condition) = &cmd.when_meson_target else {
            return Ok(true);
        };
        // Read after build, not during profile resolution: configuration may
        // have just been created or regenerated, or options may have changed.
        let path = project.join(&condition.introspection);
        let contents = fs::read(&path)
            .map_err(|err| format!("cannot read Meson targets {}: {err}", path.display()))?;
        #[derive(serde::Deserialize)]
        struct Target {
            name: String,
        }
        let targets: Vec<Target> = serde_json::from_slice(&contents)
            .map_err(|err| format!("invalid Meson targets {}: {err}", path.display()))?;
        Ok(targets.iter().any(|target| target.name == condition.name))
}
