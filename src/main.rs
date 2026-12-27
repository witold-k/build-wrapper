// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::CommandSpec;
use build_wrapper::process::OutputMode;
use build_wrapper::progress;
use build_wrapper::{
    BltRunner, BuildCommands, BuildConfig, BuildSystem, EnvironmentMode, ExecutionEnvironment,
    MuxSystem, RunReport, SetupMode, Stage, StageResult, StageStatus, VcSystem,
};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn usage() -> &'static str {
    r#"build-wrapper - Build, lint and test projects

USAGE:
    build-wrapper [OPTIONS]
    build-wrapper -r [DIR] [OPTIONS]

OPTIONS:
    -h, --help
        Show this help message.

    --project DIR
        Project directory (default: current directory).

    -r, --recursive [DIR]
        Discover and validate projects recursively.
        Defaults to the current directory when DIR is omitted.
        Continue processing other projects after a failure.

    --system SYSTEM
        Override automatic build-system detection.
        Supported: bitbake, cargo, cmake, conan, just, lake, lean, make, maven, meson.

    --update [REMOTE]
        Update the current working copy before setup/build/lint/test.
        Uses its native VC executable; optional remote overrides the default.

    --latest
        Fetch all Git remotes, switch to the newest remote branch, then build.
        Requires clean tracked files; existing branches are fast-forwarded only.

    --vc-system SYSTEM
        Override VC detection for --update: git, svn, mercurial, bazaar, pijul.

    --cb
        Copy the current multiplexer pane and full scrollback to the clipboard.
        Alone: copy only. With other options: copy after execution, even on failure.

    --mux-system SYSTEM
        Override --cb detection: tmux, zellij, rmux, psmux.

    --environment MODE
        Execution environment: auto (default), native, or pixi.

    --pixi-env NAME
        Select a named Pixi environment; requires a Pixi manifest.

    --pixi-manifest FILE
        Explicit Pixi manifest (useful for shared workspaces outside the source tree).

    -i, --isolated
        Use $HOME/.products/<project path relative to HOME>.
        Existing isolated directories are selected automatically.
        Supported for Cargo, CMake and Meson.

    --clean
        Clean the selected output directory and exit without building.
        Can be combined with --isolated or --target.

    --mrproper
        DESTRUCTIVE: clean build outputs and reset the entire Git repository,
        including ignored/untracked files and recursive submodules.

    --target DIR
        Override the build target directory.
        Defaults to the selected build system's conventional directory.

    --commands FILE.json
        Replace the detected build commands with a JSON BuildCommands file.

    --setup MODE
        Control the setup stage: auto (default), always, or never.

    --no-setup
        Skip the setup stage; equivalent to --setup never.

    --configure-arg ARG
        Append an argument to CMake, Meson or Conan setup.
        For Conan, shared arguments also reach the build and export-pkg commands.
        May be specified multiple times.

    --recipe RECIPE
        BitBake recipe or image; repeat for multiple targets.

    --test-task TASK
        Optional BitBake task to execute after a successful build.

    --force
        Ignore any successful validation receipt and execute the full pipeline.

    --install
        Build, lint and test in release mode, then install on success.
        Supported: Cargo, CMake, Meson, Conan.

    --configure
        Run setup (including Conan preparation for Meson projects), without building.
        Use --configure -- ARGS... to forward additional setup arguments.

    --erroronly
        Discard child stdout; keep stderr and stage status. With --json, retain the report.

    --debug
        Show detailed validation-cache diagnostics on stderr.

    --json
        Emit a JSON report instead of human-readable output.
        Recursive mode emits one aggregate report.

RECURSIVE MODE:
    Supports --isolated, --force, --setup, --no-setup, --environment, --pixi-env, --debug and --json.
    Single-project overrides and --configure are not supported.
    Skips .products, .git, .lake, .pixi, target, build, node_modules,
    .build-wrapper-cache and directory symlinks.

EXAMPLES:
    build-wrapper
    build-wrapper --project ./my-project
    build-wrapper --update github
    build-wrapper --cb
    build-wrapper --cb --mux-system rmux
    build-wrapper --system cmake --setup always
    build-wrapper --configure -- -DCMAKE_BUILD_TYPE=Release
    build-wrapper -r
    build-wrapper --recursive ./projects --json

EXIT CODES:
    0    All requested stages succeeded.
    1    Validation failed in at least one project.
    2    Configuration or discovery error (including no projects found).

Commands are executed directly, never through a shell.
"#
}

fn take_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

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
            build_wrapper::git_latest::latest_with_output(&project, output_mode)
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
            Some(build_wrapper::git_mrproper::repository_root(&project)?)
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
            build_wrapper::clean::clean_with_output(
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
            let stage = build_wrapper::git_mrproper::mrproper_with_output(&root, output_mode);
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
        if let Some((prepare, native_file)) =
            conan_meson_prepare(&project, system, &config.target_dir)
        {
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
        let output = build_wrapper::process::execute_with_output(setup, &project, output_mode)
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
    if let Err(err) = build_wrapper::cache::invalidate(project) {
        progress::emit(format_args!("Cannot invalidate validation cache: {err}"));
    }
}

fn invalidate_selected_cache(project: &Path, system: BuildSystem, target: &Path) {
    if let Err(err) = build_wrapper::cache::invalidate_target(project, system, target) {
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
        match build_wrapper::cache::ValidationCache::new(runner, system, target, environment) {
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
) -> Result<build_wrapper::RunReport, build_wrapper::BuildError> {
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

fn print_stage_result(result: &build_wrapper::StageResult, project: &Path) {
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

fn conan_meson_prepare(
    project: &Path,
    system: BuildSystem,
    target: &Path,
) -> Option<(build_wrapper::CommandSpec, PathBuf)> {
    if system != BuildSystem::Meson || !project.join("conanfile.txt").is_file() {
        return None;
    }
    let folder = if target.is_absolute() {
        target.to_path_buf()
    } else {
        project.join(target)
    };
    // Conan's MesonToolchain generator writes the native file to the
    // requested output directory. This uses the same folder for both tools.
    let prepare = BuildSystem::Conan
        .commands(project, target)
        .setup
        .expect("Conan always has an install command");
    Some((prepare, folder.join("conan_meson_native.ini")))
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ProjectConfig {
    #[serde(default)]
    conan: ConanConfig,
}

#[derive(serde::Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ConanConfig {
    #[serde(default)]
    local_recipes: Vec<PathBuf>,
}

struct ConanBootstrap {
    check: CommandSpec,
    detect: CommandSpec,
    exports: Vec<CommandSpec>,
}

impl ConanBootstrap {
    fn apply(self, runner: &mut BltRunner) {
        runner.profile_check = Some(self.check);
        runner.profile_detect = Some(self.detect);
        runner.recipe_exports = self.exports;
    }
}

fn conan_bootstrap(
    project: &Path,
    environment: &ExecutionEnvironment,
) -> Result<ConanBootstrap, String> {
    let path = project.join("build-wrapper.toml");
    let config = match fs::read_to_string(&path) {
        Ok(contents) => toml::from_str::<ProjectConfig>(&contents)
            .map_err(|err| format!("invalid {}: {err}", path.display()))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ProjectConfig::default(),
        Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
    };
    let mut exports = Vec::new();
    for recipe in config.conan.local_recipes {
        if recipe.is_absolute() || recipe.as_os_str().is_empty() {
            return Err("Conan local_recipes entries must be relative to the project".into());
        }
        let resolved = project
            .join(&recipe)
            .canonicalize()
            .map_err(|err| format!("invalid local Conan recipe {}: {err}", recipe.display()))?;
        if !resolved.starts_with(project) || !resolved.join("conanfile.py").is_file() {
            return Err(format!(
                "local Conan recipe must be a project directory containing conanfile.py: {}",
                recipe.display()
            ));
        }
        let resolved = resolved.to_str().ok_or("local recipe path is not UTF-8")?;
        exports
            .push(environment.wrap_command(CommandSpec::new("conan").args(["export", resolved]))?);
    }
    Ok(ConanBootstrap {
        check: environment.wrap_command(CommandSpec::new("conan").args([
            "profile",
            "list",
            "--format=json",
        ]))?,
        detect: environment.wrap_command(CommandSpec::new("conan").args(["profile", "detect"]))?,
        exports,
    })
}

fn release_install(
    system: BuildSystem,
    config: &BuildConfig,
    commands: &mut BuildCommands,
) -> Result<CommandSpec, String> {
    let target = config.project_dir.join(&config.target_dir);
    let target_arg = target.to_str().ok_or("target path is not UTF-8")?;
    match system {
        BuildSystem::Cargo => {
            for cmd in [&mut commands.build, &mut commands.lint, &mut commands.test]
                .into_iter()
                .flatten()
            {
                cmd.args.push("--release".into());
            }
            Ok(CommandSpec::new("cargo").args([
                "install",
                "--path",
                ".",
                "--target-dir",
                target_arg,
            ]))
        }
        BuildSystem::Cmake => {
            commands
                .setup
                .as_mut()
                .unwrap()
                .args
                .push("-DCMAKE_BUILD_TYPE=Release".into());
            commands
                .build
                .as_mut()
                .unwrap()
                .args
                .extend(["--config".into(), "Release".into()]);
            commands
                .test
                .as_mut()
                .unwrap()
                .args
                .extend(["-C".into(), "Release".into()]);
            Ok(CommandSpec::new("cmake").args(["--install", target_arg, "--config", "Release"]))
        }
        BuildSystem::Meson => {
            let setup = commands.setup.as_mut().unwrap();
            setup.args.push("--buildtype=release".into());
            if target.join("meson-private/coredata.dat").is_file() {
                setup.args.push("--reconfigure".into());
            }
            Ok(CommandSpec::new("meson").args(["install", "-C", target_arg, "--no-rebuild"]))
        }
        BuildSystem::Conan => {
            // Export the binaries just built and validated, rather than
            // rebuilding them in the cache with conan create.
            let release = ["-s:h", "build_type=Release"];
            for cmd in [&mut commands.setup, &mut commands.build]
                .into_iter()
                .flatten()
            {
                cmd.args.extend(release.map(str::to_owned));
            }
            Ok(CommandSpec::new("conan")
                .args(["export-pkg", ".", "--output-folder", target_arg])
                .args(config.setup_args.clone())
                .args(release))
        }
        _ => Err(format!("--install is not supported for {system:?}")),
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

fn select_target(
    project: &Path,
    system: BuildSystem,
    explicit: Option<PathBuf>,
    isolated: bool,
    environment: &ExecutionEnvironment,
) -> Result<PathBuf, String> {
    if let Some(target) = explicit {
        return Ok(target);
    }
    let supported = matches!(
        system,
        BuildSystem::Cargo | BuildSystem::Cmake | BuildSystem::Meson
    );
    if !supported && isolated {
        return Err(format!(
            "isolated build directory is not supported for {system:?}"
        ));
    }
    let candidate = env::var_os("HOME")
        .and_then(|home| PathBuf::from(home).canonicalize().ok())
        .and_then(|home| {
            let relative = project.strip_prefix(&home).ok()?;
            if relative.as_os_str().is_empty() || relative.starts_with(".products") {
                return None;
            }
            Some(home.join(".products").join(relative))
        });
    if let Some(path) = candidate.filter(|path| supported && (isolated || path.is_dir())) {
        return Ok(path);
    }
    if isolated {
        return Err(
            "isolated builds require a source directory below HOME, outside .products".to_owned(),
        );
    }
    system.resolve_default_target_dir(project, environment)
}

fn discover(root: &Path) -> Result<Vec<(PathBuf, BuildSystem)>, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("invalid recursive directory {}: {e}", root.display()))?;
    let mut pending = vec![root];
    let mut projects = Vec::new();
    while let Some(dir) = pending.pop() {
        // Yocto work trees contain generated projects and must be built with
        // explicit recipe selection rather than recursively as native projects.
        if BuildSystem::is_bitbake_build_dir(&dir) || dir.join("oe-init-build-env").is_file() {
            continue;
        }
        if let Some(system) = BuildSystem::detect(&dir) {
            projects.push((dir.clone(), system));
        }
        let entries =
            fs::read_dir(&dir).map_err(|e| format!("cannot scan {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot scan {}: {e}", dir.display()))?;
            let kind = entry
                .file_type()
                .map_err(|e| format!("cannot inspect {}: {e}", entry.path().display()))?;
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some(
                    ".products"
                        | ".git"
                        | ".svn"
                        | ".hg"
                        | ".bzr"
                        | ".pijul"
                        | ".lake"
                        | ".pixi"
                        | "target"
                        | "build"
                        | "node_modules"
                        | ".build-wrapper-cache"
                )
            ) {
                continue;
            }
            pending.push(entry.path());
        }
    }
    projects.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(projects)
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

fn main() {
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
            .and_then(|text| build_wrapper::clipboard::copy(&text));
        if let Err(err) = result {
            eprintln!("clipboard: {err}");
            if code == 0 {
                code = 2;
            }
        }
    }
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod isolated_tests {
    use super::*;

    #[test]
    fn explicit_target_takes_precedence() {
        let target = PathBuf::from("custom");
        assert_eq!(
            select_target(
                Path::new("/"),
                BuildSystem::Cargo,
                Some(target.clone()),
                false,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            target
        );
    }

    #[test]
    fn unsupported_isolation_is_rejected() {
        assert!(
            select_target(
                Path::new("/"),
                BuildSystem::Make,
                None,
                true,
                &ExecutionEnvironment::Native
            )
            .is_err()
        );
    }

    #[test]
    fn outside_home_uses_default_or_rejects_isolation() {
        assert_eq!(
            select_target(
                Path::new("/"),
                BuildSystem::Cmake,
                None,
                false,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            PathBuf::from("build")
        );
        assert!(
            select_target(
                Path::new("/"),
                BuildSystem::Cargo,
                None,
                true,
                &ExecutionEnvironment::Native
            )
            .is_err()
        );
    }

    #[test]
    fn isolated_path_is_mirrored_and_reused() {
        let Some(home) = env::var_os("HOME").and_then(|h| PathBuf::from(h).canonicalize().ok())
        else {
            return;
        };
        let relative = PathBuf::from(format!(
            "build-wrapper-isolation-test-{}",
            std::process::id()
        ))
        .join("nested/project");
        let project = home.join(&relative);
        let product = home.join(".products").join(&relative);
        assert_eq!(
            select_target(
                &project,
                BuildSystem::Cargo,
                None,
                true,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            product
        );
        assert_eq!(
            select_target(
                &project,
                BuildSystem::Cmake,
                None,
                false,
                &ExecutionEnvironment::Native
            )
            .unwrap(),
            PathBuf::from("build")
        );
        fs::create_dir_all(&product).unwrap();
        let actual = select_target(
            &project,
            BuildSystem::Cargo,
            None,
            false,
            &ExecutionEnvironment::Native,
        );
        fs::remove_dir_all(
            home.join(".products")
                .join(relative.components().next().unwrap().as_os_str()),
        )
        .unwrap();
        assert_eq!(actual.unwrap(), product);
    }
}
