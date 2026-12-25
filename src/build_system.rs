// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::command::{BuildCommands, CommandSpec, MesonTarget};
use crate::{ExecutionEnvironment, process};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Built-in command profiles. Explicit command overrides are always possible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildSystem {
    Bitbake,
    Cargo,
    Conan,
    Cmake,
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
            "bitbake" => Some(Self::Bitbake),
            "conan" => Some(Self::Conan),
            "cargo" => Some(Self::Cargo),
            "cmake" => Some(Self::Cmake),
            "just" => Some(Self::Just),
            "lake" | "lean" => Some(Self::Lake),
            "make" => Some(Self::Make),
            "maven" => Some(Self::Maven),
            "meson" => Some(Self::Meson),
            _ => None,
        }
    }

    /// An initialized BitBake directory takes priority. Python Conan recipes
    /// own their build; text-only Conan dependencies can accompany a Meson
    /// project, which must still execute the actual native build.
    /// An explicit choice avoids ambiguities (e.g. both Cargo.toml and Justfile).
    pub fn detect(dir: &Path) -> Option<Self> {
        if Self::is_bitbake_build_dir(dir) {
            Some(Self::Bitbake)
        } else if dir.join("Cargo.toml").is_file() {
            Some(Self::Cargo)
        } else if dir.join("lakefile.lean").is_file() || dir.join("lakefile.toml").is_file() {
            Some(Self::Lake)
        } else if dir.join("conanfile.py").is_file() {
            Some(Self::Conan)
        } else if dir.join("meson.build").is_file() {
            Some(Self::Meson)
        } else if dir.join("conanfile.txt").is_file() {
            Some(Self::Conan)
        } else if dir.join("CMakeLists.txt").is_file() {
            Some(Self::Cmake)
        } else if dir.join("pom.xml").is_file() {
            Some(Self::Maven)
        } else if dir.join("Justfile").is_file() {
            Some(Self::Just)
        } else if dir.join("Makefile").is_file() {
            Some(Self::Make)
        } else {
            None
        }
    }

    pub fn is_bitbake_build_dir(dir: &Path) -> bool {
        dir.join("conf/bblayers.conf").is_file() && dir.join("conf/local.conf").is_file()
    }

    /// Resolve the native default target directory, falling back to the
    /// conventional path for compatibility with existing infallible callers.
    /// Use resolve_default_target_dir to report metadata errors and to query
    /// Cargo inside the same environment as the build.
    pub fn default_target_dir(self, project: &Path) -> PathBuf {
        self.resolve_default_target_dir(project, &ExecutionEnvironment::Native)
            .unwrap_or_else(|_| self.conventional_target_dir())
    }

    /// Resolve Cargo's effective target directory rather than guessing it.
    /// This respects workspace roots, Cargo configuration and environment
    /// variables, including those provided by Pixi.
    pub fn resolve_default_target_dir(
        self,
        project: &Path,
        environment: &ExecutionEnvironment,
    ) -> Result<PathBuf, String> {
        if self != Self::Cargo {
            return Ok(self.conventional_target_dir());
        }
        let command = environment.wrap_command(CommandSpec::new("cargo").args([
            "metadata",
            "--no-deps",
            "--format-version=1",
        ]))?;
        let output = process::execute(&command, project).map_err(|error| {
            format!(
                "cannot run cargo metadata in {}: {error}",
                project.display()
            )
        })?;
        if !output.status.success() {
            return Err(format!(
                "cargo metadata failed in {} ({}): {}",
                project.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim_end(),
            ));
        }
        #[derive(Deserialize)]
        struct Metadata {
            target_directory: PathBuf,
        }
        let metadata: Metadata = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("invalid cargo metadata in {}: {error}", project.display()))?;
        if !metadata.target_directory.is_absolute() {
            return Err(format!(
                "cargo metadata returned a non-absolute target_directory in {}",
                project.display()
            ));
        }
        Ok(metadata.target_directory)
    }

    fn conventional_target_dir(self) -> PathBuf {
        let relative = match self {
            Self::Cargo | Self::Just | Self::Maven => "target",
            Self::Lake => ".lake/build",
            Self::Cmake | Self::Conan | Self::Make | Self::Meson => "build",
            Self::Bitbake => ".",
        };
        PathBuf::from(relative)
    }

    /// Marker indicating that configuration has completed.
    pub fn setup_marker(self, project: &Path, target: &Path) -> Option<PathBuf> {
        let target = if target.is_absolute() {
            target.to_path_buf()
        } else {
            project.join(target)
        };
        match self {
            Self::Cmake => Some(target.join("CMakeCache.txt")),
            Self::Meson => Some(target.join("meson-private").join("coredata.dat")),
            _ => None,
        }
    }

    /// Append user-supplied options to the setup command.
    pub fn commands_with_config_args(
        self,
        project: &Path,
        target: &Path,
        config_args: &[String],
    ) -> BuildCommands {
        let mut commands = self.commands(project, target);
        if let Some(setup) = &mut commands.setup {
            setup.args.extend_from_slice(config_args);
        }
        // Conan build resolves dependencies again; shared configuration must
        // reach both invocations, including host and build profiles.
        if let Some(build) = commands.build.as_mut().filter(|_| self == Self::Conan) {
            build.args.extend_from_slice(config_args);
        }
        commands
    }

    /// Resolve a profile with explicit BitBake targets or Conan configuration.
    /// No environment scripts are sourced and no commands execute here.
    pub fn commands_with_config(self, config: &BuildConfig) -> Result<BuildCommands, String> {
        if self == Self::Bitbake {
            if !Self::is_bitbake_build_dir(&config.project_dir) {
                return Err("BitBake requires an initialized build directory (conf/local.conf and conf/bblayers.conf); source oe-init-build-env first".into());
            }
            if config.target_dir != Path::new(".") && config.target_dir != config.project_dir {
                return Err(
                    "BitBake uses its initialized build directory; --target cannot relocate it"
                        .into(),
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
                return Err(
                    "BitBake requires at least one valid --recipe RECIPE (or image)".into(),
                );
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
            return Ok(BuildCommands {
                build: Some(CommandSpec::new("bitbake").args(config.build_targets.clone())),
                test,
                ..Default::default()
            });
        }
        if !config.build_targets.is_empty() || config.test_task.is_some() {
            return Err("--recipe and --test-task are only supported for BitBake".into());
        }
        let commands = self.commands_with_config_args(
            &config.project_dir,
            &config.target_dir,
            &config.setup_args,
        );
        if commands.setup.is_none() && !config.setup_args.is_empty() {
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
        let t = target.to_string_lossy().into_owned();
        let p = project.to_string_lossy().into_owned();
        match self {
            // No safe default recipe exists. Use commands_with_config.
            Self::Bitbake => BuildCommands::default(),
            Self::Conan => {
                let setup = CommandSpec::new("conan").args([
                    "install",
                    ".",
                    "--output-folder",
                    &t,
                    "--build=missing",
                ]);
                // A text-only recipe describes dependencies, not build logic.
                let build = project.join("conanfile.py").is_file().then(|| {
                    CommandSpec::new("conan").args([
                        "build",
                        ".",
                        "--output-folder",
                        &t,
                        "--build=missing",
                    ])
                });
                // Conan drives the build, but projects using Meson should
                // expose Meson's tests as a separate BLT stage. Check the
                // generated test inventory after the Conan build completes.
                let test = project.join("meson.build").is_file().then(|| {
                    CommandSpec {
                        when_meson_tests: Some(target.join("meson/meson-info/intro-tests.json")),
                        ..CommandSpec::new("meson").args([
                            "test".to_owned(),
                            "-C".to_owned(),
                            target.join("meson").to_string_lossy().into_owned(),
                            "--no-rebuild".to_owned(),
                            "--print-errorlogs".to_owned(),
                        ])
                    }
                });
                BuildCommands {
                    setup: Some(setup),
                    build,
                    test,
                    ..Default::default()
                }
            }
            Self::Cargo => BuildCommands {
                build: Some(CommandSpec::new("cargo").args([
                    "build".to_owned(),
                    "--target-dir".to_owned(),
                    t.clone(),
                ])),
                lint: Some(CommandSpec::new("cargo").args([
                    "clippy".to_owned(),
                    "--target-dir".to_owned(),
                    t.clone(),
                ])),
                test: Some(CommandSpec::new("cargo").args([
                    "test".to_owned(),
                    "--target-dir".to_owned(),
                    t,
                ])),
                ..Default::default()
            },
            Self::Cmake => BuildCommands {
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
            },
            Self::Meson => BuildCommands {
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
            },
            Self::Lake => BuildCommands {
                build: Some(CommandSpec::new("lake").args(["build"])),
                ..Default::default()
            },
            Self::Maven => BuildCommands {
                // Maven's output directory comes from the POM and is not
                // reliably overridden using -DoutputDirectory.
                build: Some(CommandSpec::new("mvn").args(["-DskipTests", "package"])),
                test: Some(CommandSpec::new("mvn").args(["test"])),
                ..Default::default()
            },
            Self::Just => BuildCommands {
                build: Some(CommandSpec::new("just").args(["build"])),
                ..Default::default()
            },
            Self::Make => BuildCommands {
                build: Some(CommandSpec::new("make")),
                ..Default::default()
            },
        }
    }
}
