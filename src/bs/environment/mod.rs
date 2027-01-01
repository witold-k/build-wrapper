// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Execution environments are independent of build-system command profiles.
use crate::{BuildCommands, CommandSpec};
use std::path::{Path, PathBuf};
mod pixi;
mod pixi_relocation;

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

impl ExecutionEnvironment {
    /// Remove only workspace-local Pixi prefixes whose recorded installation
    /// path proves that they have been moved. The next normal Pixi invocation
    /// recreates them. Resolution and command wrapping stay side-effect free.
    pub fn recover_relocated_prefixes(&self) -> Result<Vec<PathBuf>, String> {
        match self {
            Self::Native => Ok(Vec::new()),
            Self::Pixi { manifest, .. } => pixi_relocation::recover(manifest),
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
        pixi::resolve(project, mode, name)
    }

    /// Wrap an individual command, including metadata probes. Use the same
    /// Pixi executable, manifest, environment and working directory as builds.
    pub fn wrap_command(&self, command: CommandSpec) -> Result<CommandSpec, String> {
        let Self::Pixi { manifest, name } = self else {
            return Ok(command);
        };
        pixi::wrap_command(command, manifest, name.as_deref())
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
