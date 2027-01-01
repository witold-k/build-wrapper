// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use crate::command::{BuildCommands, CommandSpec};
use crate::process::{self, OutputMode};
use crate::result::{RunReport, Stage, StageResult, StageStatus};
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::PathBuf;

#[derive(Debug)]
pub enum BuildError {
    MissingBuildCommand,
    MissingSetupCommand,
    InvalidProjectDirectory(PathBuf),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBuildCommand => write!(f, "no build command configured"),
            Self::MissingSetupCommand => write!(f, "no setup command configured"),
            Self::InvalidProjectDirectory(path) => {
                write!(f, "project directory does not exist: {}", path.display())
            }
        }
    }
}
impl Error for BuildError {}

/// Policy for running the configuration/setup stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupMode {
    /// Configure only when the build directory has no recognized configuration.
    Auto,
    /// Always invoke setup, including for already configured build directories.
    Always,
    /// Never invoke setup.
    Never,
}

/// One deterministic validation pass. Does not repair, retry, or call an LLM.
#[derive(Clone, Debug)]
pub struct BltRunner {
    pub project_dir: PathBuf,
    pub commands: BuildCommands,
    /// Optional dependency preparation executed before setup, even if the
    /// configured Meson directory already exists.
    pub prepare: Option<CommandSpec>,
    pub profile_check: Option<CommandSpec>,
    pub profile_detect: Option<CommandSpec>,
    pub recipe_exports: Vec<CommandSpec>,
    pub install: Option<CommandSpec>,
    /// The install command also performs the production build (Cargo).
    /// Allows the separate build stage to be omitted, after lint and tests.
    pub install_builds: bool,
    /// Run bootstrap, preparation and setup only (no build, lint, test or install).
    pub configure_only: bool,
    pub run_setup: bool,
    pub setup_mode: SetupMode,
    pub setup_marker: Option<PathBuf>,
}

impl BltRunner {
    pub fn new(project_dir: impl Into<PathBuf>, commands: BuildCommands) -> Self {
        Self {
            project_dir: project_dir.into(),
            commands,
            prepare: None,
            profile_check: None,
            profile_detect: None,
            recipe_exports: Vec::new(),
            install: None,
            install_builds: false,
            configure_only: false,
            run_setup: true,
            setup_mode: SetupMode::Always,
            setup_marker: None,
        }
    }

    /// Fail fast in setup → build → lint → test order.
    ///
    /// Every stage is recorded: missing optional commands are Skipped;
    /// stages after a failure are NotRun. A command launch failure is a
    /// Failed stage with error text rather than a panic.
    pub fn run(&self) -> Result<RunReport, BuildError> {
        self.run_with_observer(|_| {})
    }

    /// Invokes the observer immediately before each configured stage executes.
    /// This is useful for CLI progress messages and external orchestration.
    pub fn run_with_observer(
        &self,
        before_stage: impl FnMut(Stage),
    ) -> Result<RunReport, BuildError> {
        self.run_with_output_mode(OutputMode::Capture, before_stage, |_| {})
    }

    /// Execute with inherited stdin/stdout/stderr. Observers receive stage
    /// starts and results immediately, including skipped and not-run results.
    /// Returned stage stdout/stderr are empty; use run() to capture output.
    pub fn run_live_with_observers(
        &self,
        before_stage: impl FnMut(Stage),
        after_stage: impl FnMut(&StageResult),
    ) -> Result<RunReport, BuildError> {
        self.run_with_output_mode(OutputMode::Live, before_stage, after_stage)
    }

    pub fn run_with_output_mode(
        &self,
        output_mode: OutputMode,
        mut before_stage: impl FnMut(Stage),
        mut after_stage: impl FnMut(&StageResult),
    ) -> Result<RunReport, BuildError> {
        if self.configure_only {
            if self.commands.setup.is_none() {
                return Err(BuildError::MissingSetupCommand);
            }
        } else if self.commands.build.is_none() && !(self.install_builds && self.install.is_some())
        {
            return Err(BuildError::MissingBuildCommand);
        }
        if !self.project_dir.is_dir() {
            return Err(BuildError::InvalidProjectDirectory(
                self.project_dir.clone(),
            ));
        }
        let setup_enabled = self.configure_only
            || (self.run_setup
                && match self.setup_mode {
                    SetupMode::Always => true,
                    SetupMode::Never => false,
                    SetupMode::Auto => self.setup_marker.as_ref().is_none_or(|marker| {
                        let marker = if marker.is_absolute() {
                            marker.clone()
                        } else {
                            self.project_dir.join(marker)
                        };
                        !marker.is_file()
                    }),
                });
        let mut results = Vec::new();
        let stages = self.stage_commands(self.configure_only, setup_enabled);
        let mut default_profile_exists = false;
        let mut failed = false;
        for (stage, command) in stages {
            let result = if failed {
                StageResult {
                    stage,
                    status: StageStatus::NotRun,
                    command: command.cloned(),
                    exit_code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    diagnostics: Vec::new(),
                    duration_ms: 0,
                    error: None,
                }
            } else if stage == Stage::ProfileDetect && default_profile_exists {
                Self::skipped(stage)
            } else if let Some(command) = command {
                let enabled = self.command_enabled(command).and_then(|enabled| {
                    if stage == Stage::Build && !enabled {
                        Err("required build target is absent".to_owned())
                    } else {
                        Ok(enabled)
                    }
                });
                match enabled {
                    Ok(true) => {
                        before_stage(stage);
                        if stage == Stage::ProfileCheck {
                            // Capture the machine-readable listing even in live mode.
                            let mut result = process::execute_stage_with_output(
                                stage,
                                command,
                                &self.project_dir,
                                OutputMode::Capture,
                            );
                            if result.succeeded() {
                                match profile_exists(&result.stdout) {
                                    Ok(exists) => default_profile_exists = exists,
                                    Err(error) => {
                                        result.status = StageStatus::Failed;
                                        result.error = Some(error);
                                    }
                                }
                            }
                            if output_mode.is_live() && !result.stderr.is_empty() {
                                eprint!("{}", result.stderr);
                            }
                            if output_mode.error_only() {
                                result.stdout.clear();
                            }
                            result
                        } else {
                            process::execute_stage_with_output(
                                stage,
                                command,
                                &self.project_dir,
                                output_mode,
                            )
                        }
                    }
                    Ok(false) => Self::skipped(stage),
                    Err(error) => StageResult {
                        stage,
                        status: StageStatus::Failed,
                        command: Some(command.clone()),
                        exit_code: None,
                        stdout: String::new(),
                        stderr: String::new(),
                        diagnostics: Vec::new(),
                        duration_ms: 0,
                        error: Some(error),
                    },
                }
            } else {
                Self::skipped(stage)
            };
            failed |= result.status == StageStatus::Failed;
            after_stage(&result);
            results.push(result);
        }
        Ok(RunReport { stages: results })
    }

    /// The ordered stage inventory shared by execution and receipt validation.
    /// Setup remains present even when its command is disabled.
    pub(crate) fn stage_commands(
        &self,
        configure_only: bool,
        setup_enabled: bool,
    ) -> Vec<(Stage, Option<&CommandSpec>)> {
        let mut stages = Vec::new();
        if self.profile_check.is_some() {
            stages.push((Stage::ProfileCheck, self.profile_check.as_ref()));
            stages.push((Stage::ProfileDetect, self.profile_detect.as_ref()));
        }
        stages.extend(
            self.recipe_exports
                .iter()
                .map(|cmd| (Stage::RecipeExport, Some(cmd))),
        );
        if self.prepare.is_some() {
            stages.push((Stage::Prepare, self.prepare.as_ref()));
        }
        stages.push((
            Stage::Setup,
            if setup_enabled {
                self.commands.setup.as_ref()
            } else {
                None
            },
        ));
        if !configure_only {
            stages.extend([
                (Stage::Build, self.commands.build.as_ref()),
                (Stage::Lint, self.commands.lint.as_ref()),
                (Stage::Test, self.commands.test.as_ref()),
            ]);
            if self.install.is_some() {
                stages.push((Stage::Install, self.install.as_ref()));
            }
        }
        stages
    }

    fn skipped(stage: Stage) -> StageResult {
        StageResult {
            stage,
            status: StageStatus::Skipped,
            command: None,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            diagnostics: Vec::new(),
            duration_ms: 0,
            error: None,
        }
    }

    pub(crate) fn command_enabled(&self, cmd: &CommandSpec) -> Result<bool, String> {
        if let Some(path) = &cmd.when_autoreconf_needed
            && !super::backends::autotools::needs_bootstrap(&self.project_dir.join(path))
        {
            return Ok(false);
        }
        if let Some(target) = &cmd.when_make_target {
            let cwd = cmd.cwd.as_ref().map(|path| self.project_dir.join(path))
                .unwrap_or_else(|| self.project_dir.clone());
            if !super::backends::make::has_target(&cwd, target) {
                return Ok(false);
            }
        }
        if let Some(inventory) = &cmd.when_meson_tests {
            let path = self.project_dir.join(inventory);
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
        let path = self.project_dir.join(&condition.introspection);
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
}

// Conan 2 returns a JSON list of profile names (some versions wrap it).
fn profile_exists(output: &str) -> Result<bool, String> {
    let value: serde_json::Value =
        serde_json::from_str(output).map_err(|err| format!("invalid Conan profile list: {err}"))?;
    let profiles = value.get("profiles").unwrap_or(&value);
    let profiles: Vec<String> = serde_json::from_value(profiles.clone())
        .map_err(|err| format!("invalid Conan profile list: {err}"))?;
    Ok(profiles.iter().any(|name| name == "default"))
}
