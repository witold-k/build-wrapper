// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod args;
pub mod progress;

use self::args::{take_value, usage};
use crate::bs::conan::{conan_bootstrap, conan_meson_prepare};
use crate::bs::install::release_install;
use crate::bs::project::{discover, select_target};
use crate::process::OutputMode;
use crate::{
    BltRunner, BuildCommands, BuildConfig, BuildSystem, EnvironmentMode, ExecutionEnvironment,
    MuxSystem, RunReport, SetupMode, Stage, StageResult, StageStatus, VcSystem,
};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn run(clipboard: &mut Option<Option<MuxSystem>>) -> Result<bool, String> {
    let mut project = PathBuf::from(".");
    let mut system_name = None;
    let mut vc_system_name = None;
    let mut mux_system_name = None;
    let mut clipboard_only = false;
    let mut clipboard_conflict = false;
    let mut update: Option<Option<String>> = None;
    let mut latest = false;
    let mut target = None;
    let mut command_file = None;
    let mut setup_mode = SetupMode::Auto;
    let mut environment_mode = EnvironmentMode::Auto;
    let mut pixi_env = None;
    let mut pixi_manifest: Option<PathBuf> = None;
    let mut config_args = Vec::new();
    let mut build_targets = Vec::new();
    let mut test_task = None;
    let mut configure_only = false;
    let mut install = false;
    let mut force = false;
    let mut clean = false;
    let mut mrproper = false;
    let mut json = false;
    let mut debug = false;
    let mut error_only = false;
    let mut recursive = None;
    let mut isolated = false;
    let mut project_explicit = false;
    let mut args = env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        if !matches!(arg.as_str(), "--cb" | "--mux-system" | "--help" | "-h") {
            clipboard_conflict = true;
        }
        match arg.as_str() {
            "--cb" => {
                if clipboard_only {
                    return Err("duplicate --cb option".into());
                }
                clipboard_only = true;
            }
            "--mux-system" => mux_system_name = Some(take_value(&mut args, &arg)?),
            "--project" => {
                project_explicit = true;
                project = PathBuf::from(take_value(&mut args, &arg)?);
            }
            "-r" | "--recursive" => {
                if recursive.is_some() {
                    return Err("duplicate recursive option".to_owned());
                }
                recursive = Some(if args.peek().is_some_and(|s| !s.starts_with('-')) {
                    PathBuf::from(args.next().unwrap())
                } else {
                    PathBuf::from(".")
                });
            }
            "-i" | "--isolated" => isolated = true,
            "--system" => system_name = Some(take_value(&mut args, &arg)?),
            "--vc-system" => vc_system_name = Some(take_value(&mut args, &arg)?),
            "--latest" => latest = true,
            "--update" => {
                if update.is_some() {
                    return Err("duplicate --update option".into());
                }
                update = Some(if args.peek().is_some_and(|s| !s.starts_with('-')) {
                    args.next()
                } else {
                    None
                });
            }
            flag if flag.starts_with("--update=") => {
                if update.is_some() {
                    return Err("duplicate --update option".into());
                }
                update = Some(Some(flag["--update=".len()..].to_owned()));
            }
            "--target" => target = Some(PathBuf::from(take_value(&mut args, &arg)?)),
            "--commands" => command_file = Some(PathBuf::from(take_value(&mut args, &arg)?)),
            "--environment" => {
                environment_mode = match take_value(&mut args, &arg)?.as_str() {
                    "auto" => EnvironmentMode::Auto,
                    "native" => EnvironmentMode::Native,
                    "pixi" => EnvironmentMode::Pixi,
                    value => return Err(format!("invalid environment mode: {value}")),
                }
            }
            "--pixi-env" => pixi_env = Some(take_value(&mut args, &arg)?),
            "--pixi-manifest" => pixi_manifest = Some(PathBuf::from(take_value(&mut args, &arg)?)),
            "--no-setup" => setup_mode = SetupMode::Never,
            "--setup" => {
                setup_mode = match take_value(&mut args, &arg)?.as_str() {
                    "auto" => SetupMode::Auto,
                    "always" => SetupMode::Always,
                    "never" => SetupMode::Never,
                    value => return Err(format!("invalid setup mode: {value}")),
                }
            }
            "--recipe" => build_targets.push(take_value(&mut args, &arg)?),
            "--test-task" => test_task = Some(take_value(&mut args, &arg)?),
            "--configure-arg" => config_args.push(take_value(&mut args, &arg)?),
            "--configure" => configure_only = true,
            "--install" => install = true,
            "--force" => force = true,
            "--clean" => clean = true,
            "--mrproper" => mrproper = true,
            "--" if configure_only => {
                config_args.extend(args);
                break;
            }
            "--json" => json = true,
            "--debug" => debug = true,
            "--erroronly" => error_only = true,
            "--help" | "-h" => {
                print!("{}", usage());
                return Ok(true);
            }
            _ => return Err(format!("unknown argument: {arg}\n{}", usage())),
        }
    }
    let output_mode = OutputMode::from_flags(json, error_only);
    force |= setup_mode == SetupMode::Always;
    if (clean || mrproper)
        && (configure_only
            || install
            || force
            || recursive.is_some()
            || command_file.is_some()
            || update.is_some()
            || latest
            || setup_mode != SetupMode::Auto
            || !config_args.is_empty()
            || test_task.is_some())
    {
        return Err("--clean and --mrproper are standalone operations; they cannot be combined with build, configure, update or recursive options".into());
    }
    if clean && mrproper {
        return Err("--mrproper already includes --clean".into());
    }
    if install
        && (configure_only
            || recursive.is_some()
            || command_file.is_some()
            || setup_mode == SetupMode::Never)
    {
        return Err("--install requires a full built-in single-project pipeline".into());
    }
    if isolated && (target.is_some() || command_file.is_some()) {
        return Err("--isolated conflicts with --target and --commands".to_owned());
    }
    if environment_mode == EnvironmentMode::Native
        && (pixi_env.is_some() || pixi_manifest.is_some())
    {
        return Err("--pixi-env and --pixi-manifest conflict with --environment native".into());
    }
    if latest
        && (update.is_some() || configure_only || recursive.is_some() || vc_system_name.is_some())
    {
        return Err("--latest is Git-only and conflicts with --update, --configure, --recursive and --vc-system".into());
    }
    if update.is_none() && vc_system_name.is_some() {
        return Err("--vc-system requires --update".into());
    }
    if update.is_some() && (configure_only || recursive.is_some()) {
        return Err("--update runs the full build pipeline and cannot be combined with --configure or --recursive".into());
    }
    if clipboard_only {
        let mux = mux_system_name
            .as_deref()
            .map(|name| {
                MuxSystem::parse(name).ok_or_else(|| format!("unsupported multiplexer: {name}"))
            })
            .transpose()?;
        *clipboard = Some(mux);
        if !clipboard_conflict {
            return Ok(true);
        }
    } else if mux_system_name.is_some() {
        return Err("--mux-system requires --cb".into());
    }
    if let Some(root) = recursive {
        if project_explicit
            || system_name.is_some()
            || target.is_some()
            || command_file.is_some()
            || configure_only
            || !config_args.is_empty()
            || !build_targets.is_empty()
            || test_task.is_some()
        {
            return Err("--recursive supports automatic detection, --isolated, --force, --setup, --environment, --pixi-env, --erroronly and --json only".to_owned());
        }
        return run_recursive(
            &root,
            setup_mode,
            (output_mode, force, debug),
            isolated,
            environment_mode,
            pixi_env.as_deref(),
            pixi_manifest.as_deref(),
        );
    }
    project = project
        .canonicalize()
        .map_err(|e| format!("invalid project directory {}: {e}", project.display()))?;
    if configure_only && setup_mode == SetupMode::Never {
        return Err("--configure conflicts with --setup never".to_owned());
    }
    // Validate incompatible command-line options before mutating a working copy.
    if command_file.is_some() {
        if !config_args.is_empty() {
            return Err("--configure-arg cannot be combined with --commands".into());
        }
        if !build_targets.is_empty() || test_task.is_some() {
            return Err("--recipe and --test-task cannot be combined with --commands".into());
        }
    }
    if let Some(name) = system_name.as_deref()
        && BuildSystem::parse(name).is_none()
    {
        return Err(format!("unsupported build system: {name}"));
    }

    // Update before discovering the build system, setup marker or Pixi
    // environment: the pull may change any of those project inputs.
    let mut update_result = None;
    if latest || update.is_some() {
        let result = if latest {
            if VcSystem::detect(&project) != Some(VcSystem::Git) {
                return Err("--latest requires a Git working copy".into());
            }
            if !json {
                progress::emit(format_args!("Version control: Git"));
                progress::emit(format_args!("Latest: Running"));
            }
            crate::git_latest::latest_with_output(&project, output_mode)
        } else {
            let remote = update.expect("update or latest requested");
            let vc = match vc_system_name.as_deref() {
                Some(name) => VcSystem::parse(name)
                    .ok_or_else(|| format!("unsupported version control system: {name}"))?,
                None => VcSystem::detect(&project)
                    .ok_or("cannot detect version control system; use --vc-system with --update")?,
            };
            if !json {
                progress::emit(format_args!("Version control: {vc:?}"));
                progress::emit(format_args!("Update: Running"));
            }
            vc.update_with_output(&project, remote.as_deref(), output_mode)
        };
        if !json {
            print_stage_result(&result, &project);
        }
        if !result.succeeded() {
            invalidate_cache(&project);
            if let Some(system) = system_name
                .as_deref()
                .and_then(BuildSystem::parse)
                .or_else(|| BuildSystem::detect(&project))
                && let Ok(environment) = resolve_environment(
                    &project,
                    environment_mode,
                    pixi_env.as_deref(),
                    pixi_manifest.as_deref(),
                )
                && let Ok(mut selected) =
                    select_target(&project, system, target.clone(), isolated, &environment)
            {
                if install && system == BuildSystem::Conan && target.is_none() {
                    selected = selected.join("install-release");
                }
                invalidate_selected_cache(&project, system, &selected);
            }
            let mut report = RunReport {
                stages: vec![result],
            };
            let mut stages = vec![Stage::Setup, Stage::Build, Stage::Lint, Stage::Test];
            if install {
                stages.push(Stage::Install);
            }
            for stage in stages {
                let result = StageResult {
                    stage,
                    status: StageStatus::NotRun,
                    command: None,
                    exit_code: None,
                    stdout: String::new(),
                    stderr: String::new(),
                    duration_ms: 0,
                    error: None,
                };
                if !json {
                    print_stage_result(&result, &project);
                }
                report.stages.push(result);
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            }
            return Ok(false);
        }
        update_result = Some(result);
    }
    if clean || mrproper {
        invalidate_cache(&project);
        let root = if mrproper {
            Some(crate::git_mrproper::repository_root(&project)?)
        } else {
            None
        };
        let system = system_name
            .as_deref()
            .and_then(BuildSystem::parse)
            .or_else(|| BuildSystem::detect(&project));
        if system.is_none()
            && (!mrproper || target.is_some() || isolated || !build_targets.is_empty())
        {
            return Err("cannot detect build system; use --system".into());
        }
        if system != Some(BuildSystem::Bitbake) && !build_targets.is_empty() {
            return Err("--recipe is only supported for BitBake".into());
        }
        if build_targets
            .iter()
            .any(|recipe| recipe.trim().is_empty() || recipe.starts_with('-'))
        {
            return Err("invalid --recipe RECIPE".into());
        }
        if target.is_some()
            && !matches!(
                system,
                Some(
                    BuildSystem::Cargo
                        | BuildSystem::Cmake
                        | BuildSystem::Meson
                        | BuildSystem::Conan
                )
            )
        {
            return Err(format!(
                "--target cannot relocate {system:?} outputs for cleaning"
            ));
        }
        if isolated
            && !matches!(
                system,
                Some(BuildSystem::Cargo | BuildSystem::Cmake | BuildSystem::Meson)
            )
        {
            return Err(format!(
                "isolated build directory is not supported for {system:?}"
            ));
        }
        let explicit_output = target.is_some() || isolated;
        let result = (|| -> Result<Option<StageResult>, String> {
            let Some(system) = system else {
                return Ok(None);
            };
            // Source cleanup must also work in BitBake trees without a
            // selected recipe: Git handles ignored/untracked local outputs.
            if mrproper && system == BuildSystem::Bitbake && build_targets.is_empty() {
                return Ok(None);
            }
            let environment = resolve_environment(
                &project,
                environment_mode,
                pixi_env.as_deref(),
                pixi_manifest.as_deref(),
            )?;
            let target = select_target(&project, system, target, isolated, &environment)?;
            if !json {
                progress::emit(format_args!(
                    "Build system: {system:?}, Environment: {environment}"
                ));
            }
            crate::clean::clean_with_output(
                system,
                &project,
                &target,
                &build_targets,
                &environment,
                output_mode,
            )
            .map(Some)
        })();
        let mut stages = Vec::new();
        match result {
            Ok(Some(result)) => stages.push(result),
            Ok(None) => {}
            Err(error) if mrproper && !explicit_output => stages.push(StageResult {
                stage: Stage::Clean,
                status: StageStatus::Failed,
                command: None,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                duration_ms: 0,
                error: Some(error),
            }),
            Err(error) => return Err(error),
        }
        if !json {
            for stage in &stages {
                print_stage_result(stage, &project);
            }
        }
        // --mrproper explicitly requests source reset even if a backend
        // is missing or its clean command fails. Retain the failed stage.
        if let Some(root) = root {
            if !json {
                progress::emit(format_args!("Mrproper: Running"));
            }
            let stage = crate::git_mrproper::mrproper_with_output(&root, output_mode);
            if !json {
                print_stage_result(&stage, &root);
            }
            stages.push(stage);
            // A tracked or restored cache receipt must not survive mrproper.
            invalidate_cache(&project);
        }
        let report = RunReport { stages };
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
        }
        return Ok(report.succeeded());
    }
    let environment = resolve_environment(
        &project,
        environment_mode,
        pixi_env.as_deref(),
        pixi_manifest.as_deref(),
    )?;
    if configure_only || command_file.is_some() {
        invalidate_cache(&project);
    }
    if command_file.is_some()
        && let Some(system) = system_name
            .as_deref()
            .and_then(BuildSystem::parse)
            .or_else(|| BuildSystem::detect(&project))
        && let Ok(selected) =
            select_target(&project, system, target.clone(), isolated, &environment)
    {
        invalidate_selected_cache(&project, system, &selected);
    }
    let mut setup_marker = None;
    let mut detected_system = None;
    let mut cache_target = None;
    let mut prepare_command = None;
    let mut install_command = None;
    let mut bootstrap = None;
    let commands: BuildCommands = if let Some(config_path) = command_file {
        let contents = fs::read_to_string(&config_path)
            .map_err(|e| format!("cannot read {}: {e}", config_path.display()))?;
        serde_json::from_str(&contents)
            .map_err(|e| format!("invalid commands JSON {}: {e}", config_path.display()))?
    } else {
        let system = match system_name {
            Some(name) => BuildSystem::parse(&name)
                .ok_or_else(|| format!("unsupported build system: {name}"))?,
            None => BuildSystem::detect(&project)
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
            && !configure_only
            && !project.join("conanfile.py").is_file()
        {
            return Err("Conan builds require conanfile.py; for conanfile.txt use --configure or provide a native build via --commands".to_owned());
        }
        // Keep Conan release packaging separate from an existing debug build.
        let release_target = install && system == BuildSystem::Conan && target.is_none();
        let mut target = select_target(&project, system, target, isolated, &environment)?;
        if release_target {
            target = target.join("install-release");
        }
        if configure_only {
            invalidate_selected_cache(&project, system, &target);
        }
        cache_target = Some(target.clone());
        setup_marker = system.setup_marker(&project, &target);
        let mut config = BuildConfig::new(&project, target);
        config.setup_args = config_args;
        config.build_targets = build_targets;
        config.test_task = test_task;
        let mut commands = system.commands_with_config(&config)?;
        if install {
            install_command =
                Some(environment.wrap_command(release_install(system, &config, &mut commands)?)?);
            setup_mode = SetupMode::Always;
        }
        if let Some((mut prepare, native_file)) =
            conan_meson_prepare(&project, system, &config.target_dir)
        {
            if install {
                prepare.args.extend(["-s:h".into(), "build_type=Release".into()]);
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
        if prepare_command.is_some() || (!configure_only && system == BuildSystem::Conan) {
            bootstrap = Some(conan_bootstrap(&project, &environment)?);
        }
        commands
    };
    let commands = environment.wrap(commands)?;
    let prepare_command = prepare_command
        .map(|cmd| environment.wrap_command(cmd))
        .transpose()?;
    let staged_configure = configure_only && prepare_command.is_some();
    if !json && (!configure_only || staged_configure) {
        match detected_system {
            Some(system) => progress::emit(format_args!(
                "Build system: {system:?}, Environment: {environment}"
            )),
            None => progress::emit(format_args!(
                "Build system: Custom, Environment: {environment}"
            )),
        }
    }
    if configure_only && !staged_configure {
        let setup = commands
            .setup
            .as_ref()
            .ok_or("--configure requires a configured setup command")?;
        let launch_error = |err| {
            format!(
                "cannot launch configure command {:?} {:?} in {}: {err}",
                setup.program,
                setup.args,
                project.display()
            )
        };
        let output = crate::process::execute_with_output(setup, &project, output_mode)
            .map_err(launch_error)?;
        if !json {
            return Ok(output.status.success());
        }
        let report = serde_json::json!({
            "command": setup,
            "exit_code": output.status.code(),
            "success": output.status.success(),
            "stdout": String::from_utf8_lossy(&output.stdout),
            "stderr": String::from_utf8_lossy(&output.stderr),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?
        );
        return Ok(output.status.success());
    }
    let mut runner = BltRunner::new(&project, commands);
    runner.prepare = prepare_command;
    runner.configure_only = configure_only;
    runner.install = install_command;
    runner.install_builds = install && detected_system == Some(BuildSystem::Cargo);
    if let Some(bootstrap) = bootstrap {
        bootstrap.apply(&mut runner);
    }
    runner.setup_mode = setup_mode;
    runner.setup_marker = setup_marker;
    let mut report = if !configure_only {
        if let (Some(system), Some(target)) = (detected_system, cache_target.as_deref()) {
            run_cached_pipeline(
                &runner,
                system,
                target,
                &environment,
                output_mode,
                force,
                debug,
            )?
        } else {
            run_pipeline(&runner, &project, output_mode).map_err(|e| e.to_string())?
        }
    } else {
        run_pipeline(&runner, &project, output_mode).map_err(|e| e.to_string())?
    };
    if let Some(result) = update_result {
        report.stages.insert(0, result);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    }
    Ok(report.succeeded())
}

fn invalidate_cache(project: &Path) {
    if let Err(err) = crate::cache::invalidate(project) {
        progress::emit(format_args!("Cannot invalidate validation cache: {err}"));
    }
}

fn invalidate_selected_cache(project: &Path, system: BuildSystem, target: &Path) {
    if let Err(err) = crate::cache::invalidate_target(project, system, target) {
        progress::emit(format_args!(
            "Cannot invalidate selected validation cache: {err}"
        ));
    }
}

fn run_cached_pipeline(
    runner: &BltRunner,
    system: BuildSystem,
    target: &Path,
    environment: &ExecutionEnvironment,
    output_mode: OutputMode,
    force: bool,
    diagnostics: bool,
) -> Result<RunReport, String> {
    let json = !output_mode.is_live();
    let started = std::time::Instant::now();
    if diagnostics {
        progress::emit(format_args!("Cache: Opening validation state"));
    }
    let cache =
        match crate::cache::ValidationCache::new(runner, system, target, environment) {
            Ok(cache) => cache.with_diagnostics(diagnostics),
            Err(err) => {
                if !json || diagnostics {
                    progress::emit(format_args!("Cache unavailable: {err}"));
                }
                invalidate_selected_cache(&runner.project_dir, system, target);
                return run_pipeline(runner, &runner.project_dir, output_mode)
                    .map_err(|err| err.to_string());
            }
        };
    let mut before = None;
    if force {
        if diagnostics {
            progress::emit(format_args!("Cache bypassed: --force"));
        }
    } else {
        if diagnostics {
            progress::emit(format_args!("Cache: Checking validation fingerprint"));
        }
        let (lookup, input) = cache.check();
        before = input;
        match lookup {
            Ok(report) => {
                if diagnostics {
                    progress::emit(format_args!(
                        "Cache hit ({} ms)",
                        started.elapsed().as_millis()
                    ));
                }
                if !json {
                    for stage in &report.stages {
                        print_stage_result(stage, &runner.project_dir);
                    }
                }
                return Ok(report);
            }
            Err(err) if diagnostics => progress::emit(format_args!(
                "Cache miss: {err} ({} ms)",
                started.elapsed().as_millis()
            )),
            Err(_) => {}
        }
    }
    cache
        .clear()
        .map_err(|err| format!("cannot invalidate validation receipt: {err}"))?;
    let before = match before {
        Some(input) => Ok(input),
        None => {
            if diagnostics {
                progress::emit(format_args!("Cache: Fingerprinting build inputs"));
            }
            cache.input_before()
        }
    };
    if let Err(err) = &before
        && (!json || diagnostics)
    {
        progress::emit(format_args!("Cache input unavailable: {err}"));
    }
    let report =
        run_pipeline(runner, &runner.project_dir, output_mode).map_err(|err| err.to_string())?;
    if report.succeeded()
        && let Ok(before) = before
    {
        if diagnostics {
            progress::emit(format_args!("Cache: Fingerprinting validated outputs"));
        }
        match cache.save(Some(&before), &report) {
            Ok(()) if diagnostics => progress::emit(format_args!("Validation receipt saved")),
            Err(err) if !json || diagnostics => {
                progress::emit(format_args!("Validation receipt not saved: {err}"))
            }
            _ => {}
        }
    }
    Ok(report)
}

fn run_pipeline(
    runner: &BltRunner,
    project: &Path,
    mode: OutputMode,
) -> Result<crate::RunReport, crate::BuildError> {
    runner.run_with_output_mode(
        mode,
        |stage| {
            if mode.is_live() {
                progress::emit(format_args!("{stage:?}: Running"));
            }
        },
        |result| {
            if mode.is_live() {
                print_stage_result(result, project);
            }
        },
    )
}

fn print_stage_result(result: &crate::StageResult, project: &Path) {
    if result.status == StageStatus::UpToDate {
        progress::emit(format_args!("{:?}: Up to date", result.stage));
    } else {
        progress::emit(format_args!("{:?}: {:?}", result.stage, result.status));
    }
    if let Some(err) = &result.error {
        eprintln!("process error: {err}");
    }
    if result.status == StageStatus::Failed {
        if let Some(command) = &result.command {
            eprintln!("command: {:?} {:?}", command.program, command.args);
            eprintln!("working directory: {}", project.display());
        }
        eprintln!("failed: {:?} (exit {:?})", result.stage, result.exit_code);
    }
}

fn resolve_environment(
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

fn run_recursive(
    root: &Path,
    setup_mode: SetupMode,
    mode: (OutputMode, bool, bool),
    isolated: bool,
    environment_mode: EnvironmentMode,
    pixi_env: Option<&str>,
    pixi_manifest: Option<&Path>,
) -> Result<bool, String> {
    let (output_mode, force, debug) = mode;
    let json = !output_mode.is_live();
    let projects = discover(root)?;
    if projects.is_empty() {
        return Err(format!("no buildable projects found in {}", root.display()));
    }
    let mut reports = Vec::new();
    let mut failed = 0;
    let total = projects.len();
    for (index, (project, system)) in projects.into_iter().enumerate() {
        if !json {
            eprintln!(
                "## [recursive {}/{}] {}",
                index + 1,
                total,
                project.display()
            );
        }
        let prepared = resolve_environment(&project, environment_mode, pixi_env, pixi_manifest)
            .and_then(|environment| {
                if !json {
                    progress::emit(format_args!(
                        "Build system: {system:?}, Environment: {environment}"
                    ));
                }
                let target = select_target(&project, system, None, isolated, &environment)?;
                let mut commands = system.commands(&project, &target);
                let mut prepare = None;
                if let Some((cmd, native_file)) = conan_meson_prepare(&project, system, &target) {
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
                let bootstrap = if prepare.is_some() || system == BuildSystem::Conan {
                    Some(conan_bootstrap(&project, &environment)?)
                } else {
                    None
                };
                Ok((target, commands, prepare, bootstrap, environment))
            });
        let (target, commands, prepare, bootstrap, environment) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                failed += 1;
                if json {
                    reports.push(serde_json::json!({"project": project, "system": system, "success": false, "error": err}));
                } else {
                    eprintln!("{}: {err}", project.display());
                }
                continue;
            }
        };
        let mut runner = BltRunner::new(&project, commands);
        runner.prepare = prepare;
        if let Some(bootstrap) = bootstrap {
            bootstrap.apply(&mut runner);
        }
        runner.setup_mode = setup_mode;
        runner.setup_marker = system.setup_marker(&project, &target);
        match run_cached_pipeline(
            &runner,
            system,
            &target,
            &environment,
            output_mode,
            force,
            debug,
        ) {
            Ok(report) => {
                let success = report.succeeded();
                if !success {
                    failed += 1;
                }
                if json {
                    reports.push(serde_json::json!({"project": project, "system": system, "success": success, "report": report}));
                }
            }
            Err(err) => {
                failed += 1;
                if json {
                    reports.push(serde_json::json!({"project": project, "system": system, "success": false, "error": err.to_string()}));
                } else {
                    eprintln!("{}: {err}", project.display());
                }
            }
        }
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "projects": reports, "total": total, "failed": failed, "success": failed == 0
            }))
            .map_err(|e| e.to_string())?
        );
    } else {
        eprintln!(
            "## [recursive] {} succeeded, {} failed",
            total - failed,
            failed
        );
    }
    Ok(failed == 0)
}

/// CLI entry point; the binary owns the process exit code.
pub fn run_cli() -> i32 {
    progress::init();
    let mut clipboard = None;
    let mut code = match run(&mut clipboard) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(err) => {
            eprintln!("{err}");
            2
        }
    };
    if let Some(mux) = clipboard {
        let result = mux
            .or_else(MuxSystem::detect)
            .ok_or_else(|| {
                "no active multiplexer detected; use --mux-system to select one".to_owned()
            })
            .and_then(MuxSystem::capture)
            .and_then(|text| crate::clipboard::copy(&text));
        if let Err(err) = result {
            eprintln!("clipboard: {err}");
            if code == 0 {
                code = 2;
            }
        }
    }
    code
}

