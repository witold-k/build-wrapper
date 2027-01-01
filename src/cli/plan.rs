// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::args::Options;
use super::cache_control::{invalidate_cache, invalidate_selected_cache};
use super::progress;
use super::report::print_build_system;
use crate::bs::backends::conan::conan_bootstrap;
use crate::bs::install::release_install;
use crate::bs::project::{select_build_target, select_target};
use crate::{
    BltRunner, BuildCommands, BuildConfig, BuildSystem, EnvironmentMode, ExecutionEnvironment,
    SetupMode,
};
use std::fs;
use std::path::{Path, PathBuf};

/// The selected environment and fully configured runner, before build execution.
pub(super) struct BuildPlan {
    pub(super) runner: BltRunner,
    pub(super) system: Option<BuildSystem>,
    pub(super) target: Option<PathBuf>,
    pub(super) environment: ExecutionEnvironment,
    pub(super) force_after_relocation: bool,
}

pub(super) fn prepare_build(options: &Options) -> Result<BuildPlan, String> {
    prepare_project(options.project.as_path(), None, options)
}

pub(super) fn prepare_recursive(
    project: &Path,
    system: BuildSystem,
    options: &Options,
) -> Result<BuildPlan, String> {
    prepare_project(project, Some(system), options)
}

/// Recursive callers already discovered the build system and have validated
/// their more restricted invocation options. Keep their early progress line,
/// native profile resolution, and preparation/probe order.
fn prepare_project(
    project: &Path,
    discovered: Option<BuildSystem>,
    options: &Options,
) -> Result<BuildPlan, String> {
    let recursive = discovered.is_some();
    let configure_only = options.configure_only;
    let command_file = &options.command_file;
    let system_name = &options.system_name;
    let target = options.target.clone();
    let isolated = options.isolated;
    let install = options.install;
    let mut setup_mode = options.setup_mode;
    let environment = resolve_environment(project, options)?;
    // Must run before target selection (Cargo metadata), cache probes or
    // Conan ProfileCheck, all of which may invoke Pixi.
    let mut relocated = recover_environment(project, &environment)?;
    if let Some(system) = discovered
        && !options.json()
    {
        print_build_system(Some(system), &environment);
    }
    if configure_only || (command_file.is_some() && !options.test_only) {
        if environment.is_container() {
            crate::cache::invalidate(project)
                .map_err(|err| format!("cannot invalidate validation cache: {err}"))?;
        } else {
            invalidate_cache(project);
        }
    }
    if !options.test_only
        && command_file.is_some()
        && let Some(system) = system_name
            .as_deref()
            .and_then(BuildSystem::parse)
            .or_else(|| BuildSystem::detect(project))
        && let Ok(selected) = select_target(project, system, target.clone(), isolated, &environment)
    {
        if environment.is_container() {
            crate::cache::invalidate_target(project, system, &selected)
                .map_err(|err| format!("cannot invalidate selected validation receipt: {err}"))?;
        } else {
            invalidate_selected_cache(project, system, &selected);
        }
    }
    let mut setup_marker = None;
    let mut detected_system = None;
    let mut cache_target = None;
    let mut prepare_command = None;
    let mut install_command = None;
    let mut bootstrap = None;
    let commands: BuildCommands = if let Some(config_path) = command_file {
        let contents = fs::read_to_string(config_path)
            .map_err(|e| format!("cannot read {}: {e}", config_path.display()))?;
        serde_json::from_str(&contents)
            .map_err(|e| format!("invalid commands JSON {}: {e}", config_path.display()))?
    } else {
        let system = match (discovered, system_name) {
            (Some(system), _) => system,
            (None, Some(name)) => BuildSystem::parse(name)
                .ok_or_else(|| format!("unsupported build system: {name}"))?,
            (None, None) => BuildSystem::detect(project)
                .ok_or("cannot detect build system; use --system or --commands")?,
        };
        detected_system = Some(system);
        system.validate_build_target(target.is_some())?;
        if !recursive && !options.test_only && !configure_only {
            system.backend().validate_pipeline(project)?;
        }
        let target = select_build_target(project, system, target, isolated, &environment, install)?;
        if environment.is_container() && !options.test_only {
            // Container-local state is not represented by host validation receipts.
            // Remove an old receipt before any mutating preparation or command.
            crate::cache::invalidate_target(project, system, &target)
                .map_err(|err| format!("cannot invalidate selected validation receipt: {err}"))?;
        }
        if !environment.is_container() && !options.test_only {
            relocated |= recover_meson_build(project, system, &target, configure_only, setup_mode)?;
        }
        if !environment.is_container() && (configure_only || relocated || (options.no_cache && !options.test_only)) {
            invalidate_selected_cache(project, system, &target);
        }
        cache_target = Some(target.clone());
        if !recursive {
            setup_marker = system.setup_marker(project, &target);
        }
        let mut config = BuildConfig::new(project, target);
        config.setup_args = options.config_args.clone();
        config.build_targets = options.build_targets.clone();
        config.test_task = options.test_task.clone();
        let mut commands = if recursive {
            system.commands(project, &config.target_dir)
        } else {
            system.commands_with_config(&config)?
        };
        if options.test_only {
            return test_plan(system, &config, commands, environment);
        }
        prepare_command = system.backend().prepare_target(&config, &mut setup_mode, configure_only)?;
        if install {
            install_command =
                Some(environment.wrap_command(release_install(system, &config, &mut commands)?)?);
            setup_mode = SetupMode::Always;
        }
        if let Some(prepare) = system.backend().prepare_commands(
            &config, &mut commands, install, configure_only, setup_marker.as_deref(),
        ) {
            prepare_command = Some(prepare);
        }
        commands
    };
    let needs_bootstrap = detected_system.is_some_and(|system| system.backend().needs_conan_bootstrap(configure_only, prepare_command.is_some()));
    // Preserve the established probe order: recursive preparation wraps its
    // commands before running Conan bootstrap; single-project preparation
    // runs bootstrap before wrapping build and preparation commands.
    let commands = if recursive {
        prepare_command = prepare_command
            .map(|cmd| environment.wrap_command(cmd))
            .transpose()?;
        let commands = environment.wrap(commands)?;
        if needs_bootstrap {
            bootstrap = Some(conan_bootstrap(project, &environment)?);
        }
        commands
    } else {
        if needs_bootstrap {
            bootstrap = Some(conan_bootstrap(project, &environment)?);
        }
        let commands = environment.wrap(commands)?;
        prepare_command = prepare_command
            .map(|cmd| environment.wrap_command(cmd))
            .transpose()?;
        commands
    };
    let mut runner = BltRunner::new(project, commands);
    runner.prepare = prepare_command;
    runner.configure_only = configure_only;
    runner.install = install_command;
    runner.install_builds = install && detected_system.is_some_and(|system| system.backend().install_builds());
    if let Some(bootstrap) = bootstrap {
        bootstrap.apply(&mut runner);
    }
    runner.setup_mode = setup_mode;
    runner.setup_marker = if let (Some(system), Some(target)) = (discovered, &cache_target) {
        system.setup_marker(project, target)
    } else {
        setup_marker
    };
    Ok(BuildPlan {
        runner,
        system: detected_system,
        target: cache_target,
        environment,
        force_after_relocation: relocated,
    })
}

// Resolve the test command before Pixi wrapping and without Conan bootstrap.
fn test_plan(
    system: BuildSystem,
    config: &BuildConfig,
    mut commands: BuildCommands,
    environment: ExecutionEnvironment,
) -> Result<BuildPlan, String> {
    let project = &config.project_dir;
    commands.test = system.backend().standalone_test(config, commands.test)?;
    Ok(BuildPlan {
        runner: BltRunner::new(project, environment.wrap(commands)?),
        system: Some(system),
        target: None,
        environment,
        force_after_relocation: false,
    })
}

pub(super) fn resolve_environment(
    project: &Path,
    options: &Options,
) -> Result<ExecutionEnvironment, String> {
    let mode = options.environment_mode;
    let name = options.pixi_env.as_deref();
    if let Some(engine) = mode.container_engine() {
        if let Some(image) = options.image.as_deref() {
            return ExecutionEnvironment::start_container(project, engine, image, &options.image_args);
        }
        let container = options
            .container
            .as_deref()
            .ok_or("missing --container NAME")?;
        return ExecutionEnvironment::connect_container(
            project,
            engine,
            container,
            options.map_source,
        );
    }
    if let Some(manifest) = options.pixi_manifest.as_deref() {
        if mode == EnvironmentMode::Native {
            return Err("--pixi-manifest conflicts with --environment native".into());
        }
        let manifest = manifest
            .canonicalize()
            .map_err(|e| format!("invalid Pixi manifest {}: {e}", manifest.display()))?;
        if !manifest.is_file()
            || !matches!(
                manifest.file_name().and_then(|s| s.to_str()),
                Some("pixi.toml" | "pyproject.toml")
            )
        {
            return Err("--pixi-manifest requires a pixi.toml or pyproject.toml file".into());
        }
        return Ok(ExecutionEnvironment::Pixi {
            manifest,
            name: name.map(str::to_owned),
        });
    }
    ExecutionEnvironment::resolve(project, mode, name)
}

/// Recover a moved local Pixi environment before any wrapped probes run, and
/// never reuse a validation receipt for the build that triggered recovery.
pub(super) fn recover_environment(
    project: &Path,
    environment: &ExecutionEnvironment,
) -> Result<bool, String> {
    let removed = environment.recover_relocated_prefixes()?;
    if removed.is_empty() {
        return Ok(false);
    }
    for path in removed {
        progress::emit(format_args!(
            "Pixi: Removed relocated environment {}; recreating on next Pixi run",
            path.display()
        ));
    }
    invalidate_cache(project);
    Ok(true)
}

fn recover_meson_build(
    project: &Path, system: BuildSystem, target: &Path, configure_only: bool, setup_mode: SetupMode,
) -> Result<bool, String> {
    let removed = crate::bs::backends::meson_relocation::recover_before_build(
        project, system, target, configure_only, setup_mode,
    )?;
    for path in &removed {
        progress::emit(format_args!(
            "Meson: Removed relocated build directory {}; recreating on next setup",
            path.display()
        ));
    }
    Ok(!removed.is_empty())
}
