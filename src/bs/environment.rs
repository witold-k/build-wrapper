// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Execution environments are independent of build-system command profiles.
use crate::{BuildCommands, CommandSpec};
use std::path::{Path, PathBuf};
use std::{env, fs};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EnvironmentMode {
    #[default]
    Auto,
    Native,
    Pixi,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionEnvironment {
    Native,
    Pixi {
        manifest: PathBuf,
        name: Option<String>,
    },
}

/// Explicit override takes precedence over the standard user installation.
/// Do not search PATH or silently fall back if an explicit executable fails.
fn pixi_binary() -> Result<String, String> {
    match env::var("PIXI_BIN") {
        Ok(program) if !program.is_empty() => Ok(program),
        Ok(_) => Err("PIXI_BIN is empty".into()),
        Err(env::VarError::NotPresent) => {
            let home = env::var("HOME").map_err(|err| {
                format!("cannot resolve Pixi executable: HOME: {err}; set PIXI_BIN")
            })?;
            if home.is_empty() {
                return Err("cannot resolve Pixi executable: HOME is empty; set PIXI_BIN".into());
            }
            Ok(Path::new(&home)
                .join(".pixi/bin/pixi")
                .to_string_lossy()
                .into_owned())
        }
        Err(err) => Err(format!("invalid PIXI_BIN: {err}")),
    }
}

impl ExecutionEnvironment {
    /// Remove only workspace-local Pixi prefixes whose recorded installation
    /// path proves that they have been moved. The next normal Pixi invocation
    /// recreates them. Resolution and command wrapping stay side-effect free.
    pub fn recover_relocated_prefixes(&self) -> Result<Vec<PathBuf>, String> {
        match self {
            Self::Native => Ok(Vec::new()),
            Self::Pixi { manifest, .. } => super::pixi_relocation::recover(manifest),
        }
    }

    /// Select the closest Pixi manifest in the project or its ancestors.
    /// A plain Python pyproject.toml does not opt into Pixi.
    pub fn resolve(
        project: &Path,
        mode: EnvironmentMode,
        name: Option<&str>,
    ) -> Result<Self, String> {
        if mode == EnvironmentMode::Native {
            return if name.is_some() {
                Err("--pixi-env conflicts with --environment native".into())
            } else {
                Ok(Self::Native)
            };
        }
        let project = project
            .canonicalize()
            .map_err(|err| format!("cannot resolve project {}: {err}", project.display()))?;
        for dir in project.ancestors() {
            let pixi = dir.join("pixi.toml");
            let pyproject = dir.join("pyproject.toml");
            let manifest = if pixi.is_file() {
                Some(pixi)
            } else if pyproject.is_file() {
                let contents = fs::read_to_string(&pyproject)
                    .map_err(|err| format!("cannot read {}: {err}", pyproject.display()))?;
                let toml: toml::Table = toml::from_str(&contents)
                    .map_err(|err| format!("invalid {}: {err}", pyproject.display()))?;
                toml.get("tool")
                    .and_then(|tool| tool.get("pixi"))
                    .and_then(toml::Value::as_table)
                    .map(|_| pyproject)
            } else {
                None
            };
            if let Some(manifest) = manifest {
                return Ok(Self::Pixi {
                    manifest,
                    name: name.map(str::to_owned),
                });
            }
        }
        if mode == EnvironmentMode::Pixi || name.is_some() {
            Err(format!("no Pixi manifest found for {}", project.display()))
        } else {
            Ok(Self::Native)
        }
    }

    /// Wrap an individual command, including metadata probes. Use the same
    /// Pixi executable, manifest, environment and working directory as builds.
    pub fn wrap_command(&self, mut command: CommandSpec) -> Result<CommandSpec, String> {
        let Self::Pixi { manifest, name } = self else {
            return Ok(command);
        };
        let manifest = manifest
            .to_str()
            .ok_or("Pixi manifest path is not valid UTF-8")?;
        let program = pixi_binary()?;
        // Keep invalid empty executables invalid.
        if command.program.is_empty() {
            return Ok(command);
        }
        let mut wrapped =
            CommandSpec::new(program).args(["run", "--manifest-path", manifest, "--executable"]);
        if let Some(name) = name {
            wrapped = wrapped.args(["--environment", name]);
        }
        wrapped.args.push("--".into());
        wrapped.args.push(std::mem::take(&mut command.program));
        wrapped.args.append(&mut command.args);
        wrapped.env = std::mem::take(&mut command.env);
        wrapped.cwd = command.cwd.take();
        wrapped.when_autoreconf_needed = command.when_autoreconf_needed.take();
        wrapped.when_make_target = command.when_make_target.take();
        wrapped.when_meson_target = command.when_meson_target.take();
        wrapped.when_meson_tests = command.when_meson_tests.take();
        Ok(wrapped)
    }

    /// Wrap every configured stage, leaving skipped stages and native commands
    /// unchanged. Pixi's executable mode avoids task-name collisions and
    /// preserves literal arguments and the component's working directory.
    pub fn wrap(&self, mut commands: BuildCommands) -> Result<BuildCommands, String> {
        for slot in [
            &mut commands.setup,
            &mut commands.build,
            &mut commands.lint,
            &mut commands.test,
        ] {
            if let Some(command) = slot.take() {
                *slot = Some(self.wrap_command(command)?);
            }
        }
        Ok(commands)
    }
}

impl std::fmt::Display for ExecutionEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Native => write!(f, "Native"),
            Self::Pixi { manifest, name } => {
                write!(f, "Pixi ({})", manifest.display())?;
                if let Some(name) = name {
                    write!(f, " [{name}]")?;
                }
                Ok(())
            }
        }
    }
}
