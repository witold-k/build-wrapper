// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::backends::{autotools, Backend, bitbake, cargo, cmake, conan, go, just, lake, make, maven, meson};
use crate::{BuildCommands, ExecutionEnvironment};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Built-in command profiles. Explicit command overrides are always possible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildSystem {
    Autotools,
    Bitbake,
    Cargo,
    Conan,
    Cmake,
    Go,
    Just,
    Lake,
    Make,
    Maven,
    Meson,
}

/// Inputs for build-system profiles that require more than a directory.
#[derive(Clone, Debug)]
pub struct BuildConfig {
    pub project_dir: PathBuf,
    pub target_dir: PathBuf,
    pub build_targets: Vec<String>,
    pub setup_args: Vec<String>,
    pub test_task: Option<String>,
}

impl BuildConfig {
    pub fn new(project_dir: impl Into<PathBuf>, target_dir: impl Into<PathBuf>) -> Self {
        Self {
            project_dir: project_dir.into(),
            target_dir: target_dir.into(),
            build_targets: Vec::new(),
            setup_args: Vec::new(),
            test_task: None,
        }
    }
}

impl BuildSystem {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "autotools" | "autoconf" | "configure" => Some(Self::Autotools),
            "bitbake" => Some(Self::Bitbake),
            "conan" => Some(Self::Conan),
            "cargo" => Some(Self::Cargo),
            "cmake" => Some(Self::Cmake),
            "go" | "golang" => Some(Self::Go),
            "just" => Some(Self::Just),
            "lake" | "lean" => Some(Self::Lake),
            "make" => Some(Self::Make),
            "maven" => Some(Self::Maven),
            "meson" => Some(Self::Meson),
            _ => None,
        }
    }

    /// One dispatch point; concrete backend commands and policy live in bs/backends/.
    pub(crate) fn backend(self) -> &'static dyn Backend {
        match self {
            Self::Autotools => &autotools::Autotools,
            Self::Bitbake => &bitbake::Bitbake,
            Self::Cargo => &cargo::Cargo,
            Self::Conan => &conan::Conan,
            Self::Cmake => &cmake::Cmake,
            Self::Go => &go::Go,
            Self::Just => &just::Just,
            Self::Lake => &lake::Lake,
            Self::Make => &make::Make,
            Self::Maven => &maven::Maven,
            Self::Meson => &meson::Meson,
        }
    }

    /// Keep detection order explicit: initialized BitBake takes priority,
    /// Python Conan recipes own their build, and a Meson project with a
    /// text-only Conan dependency file still uses Meson.
    pub fn detect(dir: &Path) -> Option<Self> {
        if let Some(system) = [
            Self::Bitbake,
            Self::Cargo,
            Self::Lake,
            Self::Conan,
            Self::Meson,
        ]
        .into_iter()
        .find(|system| system.backend().detect(dir))
        {
            return Some(system);
        }
        if conan::has_text_recipe(dir) {
            return Some(Self::Conan);
        }
        [Self::Cmake, Self::Maven, Self::Autotools, Self::Go, Self::Just, Self::Make]
            .into_iter()
            .find(|system| system.backend().detect(dir))
    }

    pub fn is_bitbake_build_dir(dir: &Path) -> bool {
        bitbake::is_build_dir(dir)
    }

    /// Resolve the native default target directory, falling back to the
    /// conventional path for compatibility with existing infallible callers.
    /// Use resolve_default_target_dir to report metadata errors and to query
    /// Cargo inside the same environment as the build.
    pub fn default_target_dir(self, project: &Path) -> PathBuf {
        self.resolve_default_target_dir(project, &ExecutionEnvironment::Native)
            .unwrap_or_else(|_| PathBuf::from(self.backend().default_target_dir()))
    }

    /// Resolve the backend's effective target directory rather than guessing it.
    pub fn resolve_default_target_dir(
        self,
        project: &Path,
        environment: &ExecutionEnvironment,
    ) -> Result<PathBuf, String> {
        self.backend()
            .resolve_default_target_dir(project, environment)
    }

    /// The profiles that can reliably redirect native outputs.
    pub(crate) fn supports_isolation(self) -> bool {
        matches!(self, Self::Cargo | Self::Cmake | Self::Meson | Self::Autotools)
    }

    /// Go's native cache and outputs are not represented by wrapper receipts.
    pub(crate) fn supports_validation_cache(self) -> bool {
        self != Self::Go
    }

    /// Cleaning explicit locations is stricter than accepting a cache target.
    pub(crate) fn supports_explicit_clean_target(self) -> bool {
        self.supports_isolation() || self == Self::Conan
    }

    pub(crate) fn validate_build_target(self, explicit: bool) -> Result<(), String> {
        if explicit && self == Self::Bitbake {
            Err("BitBake uses its initialized build directory; use --project instead of --target".into())
        } else if explicit && self == Self::Go {
            Err("Go manages its native cache and outputs; use --commands for custom output flags instead of --target".into())
        } else {
            Ok(())
        }
    }

    pub(crate) fn release_target(self, target: PathBuf, explicit: bool, install: bool) -> PathBuf {
        if install && !explicit && self == Self::Conan {
            target.join("install-release")
        } else {
            target
        }
    }

    /// Actual output location, not the command cwd (BitBake uses both).
    pub(crate) fn effective_output(self, project: &Path, target: &Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
        if self == Self::Bitbake {
            bitbake::output_dir(project)
        } else {
            Ok(project.join(target))
        }
    }

    /// Marker indicating that configuration has completed.
    pub fn setup_marker(self, project: &Path, target: &Path) -> Option<PathBuf> {
        let target = if target.is_absolute() {
            target.to_path_buf()
        } else {
            project.join(target)
        };
        self.backend().setup_marker(&target)
    }

    /// Append user-supplied options to the appropriate backend commands.
    pub fn commands_with_config_args(
        self,
        project: &Path,
        target: &Path,
        config_args: &[String],
    ) -> BuildCommands {
        let mut commands = self.commands(project, target);
        self.backend()
            .append_config_args(&mut commands, config_args);
        commands
    }

    /// Resolve a profile with explicit BitBake targets or Conan configuration.
    /// No environment scripts are sourced and no commands execute here.
    pub fn commands_with_config(self, config: &BuildConfig) -> Result<BuildCommands, String> {
        if self == Self::Bitbake {
            return bitbake::commands_with_config(config);
        }
        if !config.build_targets.is_empty() || config.test_task.is_some() {
            return Err("--recipe and --test-task are only supported for BitBake".into());
        }
        let commands = self.commands_with_config_args(
            &config.project_dir,
            &config.target_dir,
            &config.setup_args,
        );
        if self != Self::Make && commands.setup.is_none() && !config.setup_args.is_empty() {
            return Err("--configure-arg requires a built-in setup command".into());
        }
        Ok(commands)
    }

    pub fn commands(self, project: &Path, target: &Path) -> BuildCommands {
        let project = project
            .canonicalize()
            .unwrap_or_else(|_| project.to_path_buf());
        let target = if target.is_absolute() {
            target.to_path_buf()
        } else {
            project.join(target)
        };
        self.backend().commands(&project, &target)
    }
}
