// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

//! Execution environments are independent of build-system command profiles.
use crate::{BuildCommands, CommandSpec};
use std::path::{Path, PathBuf};
pub(crate) mod container;
pub use container::{ContainerEngine, ContainerEnvironment};
mod pixi;
mod pixi_relocation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EnvironmentMode {
    #[default]
    Auto,
    Native,
    Pixi,
    Docker,
    Podman,
}

impl EnvironmentMode {
    pub fn container_engine(self) -> Option<ContainerEngine> {
        match self {
            Self::Docker => Some(ContainerEngine::Docker),
            Self::Podman => Some(ContainerEngine::Podman),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionEnvironment {
    Native,
    Pixi {
        manifest: PathBuf,
        name: Option<String>,
    },
    Container(ContainerEnvironment),
}

impl ExecutionEnvironment {
    /// Remove only workspace-local Pixi prefixes whose recorded installation
    /// path proves that they have been moved. The next normal Pixi invocation
    /// recreates them. Resolution and command wrapping stay side-effect free.
    pub fn recover_relocated_prefixes(&self) -> Result<Vec<PathBuf>, String> {
        match self {
            Self::Native | Self::Container(_) => Ok(Vec::new()),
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
        if mode.container_engine().is_some() {
            return Err("container environments require an existing container".into());
        }
        pixi::resolve(project, mode, name)
    }

    /// Connect to an existing container; inspect and verify its local bind mount.
    pub fn connect_container(
        project: &Path,
        engine: ContainerEngine,
        name: &str,
        map_source: bool,
    ) -> Result<Self, String> {
        ContainerEnvironment::connect(engine, name, project, map_source).map(Self::Container)
    }

    /// Start a temporary container from a local image, with host identity mapping.
    pub fn start_container(
        project: &Path,
        engine: ContainerEngine,
        image: &str,
        args: &[String],
    ) -> Result<Self, String> {
        ContainerEnvironment::start(engine, image, project, args).map(Self::Container)
    }

    pub fn is_container(&self) -> bool {
        matches!(self, Self::Container(_))
    }

    /// Host-inspected files must have the same location in the container.
    pub(crate) fn validate_path(&self, path: &Path) -> Result<(), String> {
        match self {
            Self::Container(environment) => environment.validate_path(path),
            _ => Ok(()),
        }
    }

    pub(crate) fn validate_removal(&self, path: &Path) -> Result<(), String> {
        match self {
            Self::Container(environment) => environment.validate_removal(path),
            _ => Ok(()),
        }
    }

    /// Wrap an individual command, including metadata probes, with the
    /// same selected execution environment and working directory as builds.
    pub fn wrap_command(&self, command: CommandSpec) -> Result<CommandSpec, String> {
        match self {
            Self::Native => Ok(command),
            Self::Pixi { manifest, name } => pixi::wrap_command(command, manifest, name.as_deref()),
            Self::Container(environment) => environment.wrap_command(command),
        }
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
            Self::Container(environment) => environment.fmt(f),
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

/// Locate the executable and first native argument in an execution command.
/// Keep the public CommandSpec shape and executed argv unchanged; only the
/// environment adapters need to know their own executable-mode prefixes.
pub(crate) fn native_command(command: &CommandSpec) -> (&str, usize) {
    let args = &command.args;
    if let Some(index) = pixi::native_program_index(args).or_else(|| container::native_program_index(command))
        && let Some(program) = args.get(index)
    {
        return (program, index + 1);
    }
    (&command.program, 0)
}
