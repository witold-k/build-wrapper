// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::args::Options;
use super::cache_control::{invalidate_cache, invalidate_selected_cache};
use super::progress;
use super::report::print_build_system;
use crate::bs::conan::{conan_bootstrap, conan_meson_prepare};
use crate::bs::install::release_install;
use crate::bs::project::select_target;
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
    let project = options.project.as_path();
    let environment_mode = options.environment_mode;
    let pixi_env = &options.pixi_env;
    let pixi_manifest = &options.pixi_manifest;
    let configure_only = options.configure_only;
    let command_file = &options.command_file;
    let system_name = &options.system_name;
    let target = options.target.clone();
    let isolated = options.isolated;
    let install = options.install;
    let mut setup_mode = options.setup_mode;
    let environment = resolve_environment(
        project,
        environment_mode,
        pixi_env.as_deref(),
        pixi_manifest.as_deref(),
    )?;
    // Must run before target selection (Cargo metadata), cache probes or
    // Conan ProfileCheck, all of which may invoke Pixi.
    let mut relocated = recover_environment(project, &environment)?;
    if configure_only || (command_file.is_some() && !options.test_only) {
        invalidate_cache(project);
    }
    if !options.test_only && command_file.is_some()
        && let Some(system) = system_name
            .as_deref()
            .and_then(BuildSystem::parse)
            .or_else(|| BuildSystem::detect(project))
        && let Ok(selected) = select_target(project, system, target.clone(), isolated, &environment)
    {
        invalidate_selected_cache(project, system, &selected);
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
        let system = match system_name {
            Some(name) => BuildSystem::parse(name)
                .ok_or_else(|| format!("unsupported build system: {name}"))?,
            None => BuildSystem::detect(project)
                .ok_or("cannot detect build system; use --system or --commands")?,
        };
        detected_system = Some(system);
        if system == BuildSystem::Bitbake && target.is_some() {
            return Err(
                "BitBake uses its initialized build directory; use --project instead of --target"
                    .to_owned(),
            );
        }
        if system == BuildSystem::Conan
            && !options.test_only
            && !configure_only
            && !project.join("conanfile.py").is_file()
        {
            return Err("Conan builds require conanfile.py; for conanfile.txt use --configure or provide a native build via --commands".to_owned());
        }
        // Keep Conan release packaging separate from an existing debug build.
        let release_target = install && system == BuildSystem::Conan && target.is_none();
        let mut target = select_target(project, system, target, isolated, &environment)?;
        if release_target {
            target = target.join("install-release");
        }
        if !options.test_only
            && (!configure_only || system == BuildSystem::Meson)
            && (system != BuildSystem::Meson || setup_mode != SetupMode::Never)
        {
            relocated |= recover_meson_build(project, system, &target)?;
        }
        if configure_only || relocated {
            invalidate_selected_cache(project, system, &target);
        }
        cache_target = Some(target.clone());
        setup_marker = system.setup_marker(project, &target);
        let mut config = BuildConfig::new(project, target);
        config.setup_args = options.config_args.clone();
        config.build_targets = options.build_targets.clone();
        config.test_task = options.test_task.clone();
        let mut commands = system.commands_with_config(&config)?;
        if options.test_only {
            return test_plan(system, &config, commands, environment);
        }
        if system == BuildSystem::Autotools {
            crate::bs::autotools::prepare_target(project, &config.target_dir)?;
            if setup_mode != SetupMode::Never || configure_only {
                prepare_command = crate::bs::autotools::bootstrap(project);
                // Reconfigure on a validation cache miss so flags/source
                // changes cannot reuse an obsolete configure invocation.
                setup_mode = SetupMode::Always;
            }
        }
        if install {
            install_command =
                Some(environment.wrap_command(release_install(system, &config, &mut commands)?)?);
            setup_mode = SetupMode::Always;
        }
        if let Some((mut prepare, native_file)) =
            conan_meson_prepare(project, system, &config.target_dir)
        {
            if install {
                prepare
                    .args
                    .extend(["-s:h".into(), "build_type=Release".into()]);
            }
            commands
                .setup
                .as_mut()
                .expect("Meson always has setup")
                .args
                .extend([
                    "--native-file".into(),
                    native_file.to_string_lossy().into_owned(),
                ]);
            prepare_command = Some(prepare);
        }
        if system == BuildSystem::Meson
            && configure_only
            && setup_marker.as_ref().is_some_and(|marker| marker.is_file())
        {
            let setup = commands.setup.as_mut().expect("Meson always has setup");
            if !setup
                .args
                .iter()
                .any(|arg| arg == "--reconfigure" || arg == "--wipe")
            {
                setup.args.push("--reconfigure".into());
            }
        }
        if (system == BuildSystem::Meson && prepare_command.is_some()) || (!configure_only && system == BuildSystem::Conan) {
            bootstrap = Some(conan_bootstrap(project, &environment)?);
        }
        commands
    };
    let commands = environment.wrap(commands)?;
    let prepare_command = prepare_command
        .map(|cmd| environment.wrap_command(cmd))
        .transpose()?;
    let mut runner = BltRunner::new(project, commands);
    runner.prepare = prepare_command;
    runner.configure_only = configure_only;
    runner.install = install_command;
    runner.install_builds = install && detected_system == Some(BuildSystem::Cargo);
    if let Some(bootstrap) = bootstrap {
        bootstrap.apply(&mut runner);
    }
    runner.setup_mode = setup_mode;
    runner.setup_marker = setup_marker;
    Ok(BuildPlan {
        runner,
        system: detected_system,
        target: cache_target,
        environment,
        force_after_relocation: relocated,
    })
}

pub(super) fn prepare_recursive(
    project: &Path,
    system: BuildSystem,
    options: &Options,
) -> Result<BuildPlan, String> {
    let environment = resolve_environment(
        project,
        options.environment_mode,
        options.pixi_env.as_deref(),
        options.pixi_manifest.as_deref(),
    )?;
    let mut relocated = recover_environment(project, &environment)?;
    if !options.json() {
        print_build_system(Some(system), &environment);
    }
    let target = select_target(project, system, None, options.isolated, &environment)?;
    if !options.test_only
        && (system != BuildSystem::Meson || options.setup_mode != SetupMode::Never)
    {
        relocated |= recover_meson_build(project, system, &target)?;
    }
    if relocated {
        invalidate_selected_cache(project, system, &target);
    }
    let mut commands = system.commands(project, &target);
    if options.test_only {
        return test_plan(system, &BuildConfig::new(project, target), commands, environment);
    }
    let mut prepare = None;
    let mut setup_mode = options.setup_mode;
    if system == BuildSystem::Autotools {
        crate::bs::autotools::prepare_target(project, &target)?;
        if setup_mode != SetupMode::Never {
            prepare = crate::bs::autotools::bootstrap(project)
                .map(|cmd| environment.wrap_command(cmd)).transpose()?;
            setup_mode = SetupMode::Always;
        }
    }
    if let Some((cmd, native_file)) = conan_meson_prepare(project, system, &target) {
        commands
            .setup
            .as_mut()
            .expect("Meson always has setup")
            .args
            .extend([
                "--native-file".into(),
                native_file.to_string_lossy().into_owned(),
            ]);
        prepare = Some(environment.wrap_command(cmd)?);
    }
    let commands = environment.wrap(commands)?;
    let bootstrap = if (system == BuildSystem::Meson && prepare.is_some()) || system == BuildSystem::Conan {
        Some(conan_bootstrap(project, &environment)?)
    } else {
        None
    };
    let mut runner = BltRunner::new(project, commands);
    runner.prepare = prepare;
    if let Some(bootstrap) = bootstrap {
        bootstrap.apply(&mut runner);
    }
    runner.setup_mode = setup_mode;
    runner.setup_marker = system.setup_marker(project, &target);
    Ok(BuildPlan {
        runner,
        system: Some(system),
        target: Some(target),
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
    use crate::CommandSpec;

    let project = &config.project_dir;
    commands.test = match system {
        BuildSystem::Conan => Some(crate::bs::conan::native_test(project, &config.target_dir)?),
        BuildSystem::Make => commands.test.or_else(|| Some(CommandSpec::new("make").args(["test"]))),
        BuildSystem::Autotools => {
            let target = project.join(&config.target_dir);
            if crate::bs::make::has_target(&target, "check") {
                commands.test
            } else if crate::bs::make::has_target(&target, "test") {
                Some(CommandSpec::new("make").args(["test"]).cwd(target))
            } else {
                commands.test
            }
        }
        BuildSystem::Just => Some(CommandSpec::new("just").args(["test"])),
        BuildSystem::Lake => Some(CommandSpec::new("lake").args(["test"])),
        _ => commands.test,
    };
    if let Some(test) = &mut commands.test
        && test.program == "ctest"
    {
        test.args.push("--no-tests=error".into());
    }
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
    mode: EnvironmentMode,
    name: Option<&str>,
    manifest: Option<&Path>,
) -> Result<ExecutionEnvironment, String> {
    if let Some(manifest) = manifest {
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

fn recover_meson_build(project: &Path, system: BuildSystem, target: &Path) -> Result<bool, String> {
    let removed = crate::bs::meson_relocation::recover(project, system, target)?;
    for path in &removed {
        progress::emit(format_args!(
            "Meson: Removed relocated build directory {}; recreating on next setup",
            path.display()
        ));
    }
    Ok(!removed.is_empty())
}
