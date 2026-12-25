// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::{BltRunner, BuildCommands, BuildConfig, BuildSystem, EnvironmentMode, ExecutionEnvironment, SetupMode, StageStatus};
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

    --environment MODE
        Execution environment: auto (default), native, or pixi.

    --pixi-env NAME
        Select a named Pixi environment; requires a Pixi manifest.

    -i, --isolated
        Use $HOME/.products/<project path relative to HOME>.
        Existing isolated directories are selected automatically.
        Supported for Cargo, CMake and Meson.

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
        For Conan, shared arguments also reach the build command.
        May be specified multiple times.

    --recipe RECIPE
        BitBake recipe or image; repeat for multiple targets.

    --test-task TASK
        Optional BitBake task to execute after a successful build.

    --configure
        Run only the configured setup command.
        Use --configure -- ARGS... to forward additional setup arguments.

    --json
        Emit a JSON report instead of human-readable output.
        Recursive mode emits one aggregate report.

RECURSIVE MODE:
    Supports --isolated, --setup, --no-setup, --environment, --pixi-env and --json.
    Single-project overrides and --configure are not supported.
    Skips .products, .git, .lake, .pixi, target, build, node_modules and directory symlinks.

EXAMPLES:
    build-wrapper
    build-wrapper --project ./my-project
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
    args.next().ok_or_else(|| format!("missing value for {flag}"))
}

fn run() -> Result<bool, String> {
    let mut project = PathBuf::from(".");
    let mut system_name = None;
    let mut target = None;
    let mut command_file = None;
    let mut setup_mode = SetupMode::Auto;
    let mut environment_mode = EnvironmentMode::Auto;
    let mut pixi_env = None;
    let mut config_args = Vec::new();
    let mut build_targets = Vec::new();
    let mut test_task = None;
    let mut configure_only = false;
    let mut json = false;
    let mut recursive = None;
    let mut isolated = false;
    let mut project_explicit = false;
    let mut args = env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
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
            "--target" => target = Some(PathBuf::from(take_value(&mut args, &arg)?)),
            "--commands" => command_file = Some(PathBuf::from(take_value(&mut args, &arg)?)),
            "--environment" => environment_mode = match take_value(&mut args, &arg)?.as_str() {
                "auto" => EnvironmentMode::Auto,
                "native" => EnvironmentMode::Native,
                "pixi" => EnvironmentMode::Pixi,
                value => return Err(format!("invalid environment mode: {value}")),
            },
            "--pixi-env" => pixi_env = Some(take_value(&mut args, &arg)?),
            "--no-setup" => setup_mode = SetupMode::Never,
            "--setup" => setup_mode = match take_value(&mut args, &arg)?.as_str() {
                "auto" => SetupMode::Auto,
                "always" => SetupMode::Always,
                "never" => SetupMode::Never,
                value => return Err(format!("invalid setup mode: {value}")),
            },
            "--recipe" => build_targets.push(take_value(&mut args, &arg)?),
            "--test-task" => test_task = Some(take_value(&mut args, &arg)?),
            "--configure-arg" => config_args.push(take_value(&mut args, &arg)?),
            "--configure" => configure_only = true,
            "--" if configure_only => {
                config_args.extend(args);
                break;
            },
            "--json" => json = true,
            "--help" | "-h" => {
                print!("{}", usage());
                return Ok(true);
            }
            _ => return Err(format!("unknown argument: {arg}\n{}", usage())),
        }
    }
    if isolated && (target.is_some() || command_file.is_some()) {
        return Err("--isolated conflicts with --target and --commands".to_owned());
    }
    if environment_mode == EnvironmentMode::Native && pixi_env.is_some() {
        return Err("--pixi-env conflicts with --environment native".into());
    }
    if let Some(root) = recursive {
        if project_explicit || system_name.is_some() || target.is_some()
            || command_file.is_some() || configure_only || !config_args.is_empty()
            || !build_targets.is_empty() || test_task.is_some()
        {
            return Err("--recursive supports automatic detection, --isolated, --setup, --environment, --pixi-env and --json only".to_owned());
        }
        return run_recursive(&root, setup_mode, json, isolated, environment_mode, pixi_env.as_deref());
    }
    project = project.canonicalize()
        .map_err(|e| format!("invalid project directory {}: {e}", project.display()))?;
    if configure_only && setup_mode == SetupMode::Never {
        return Err("--configure conflicts with --setup never".to_owned());
    }
    let mut setup_marker = None;
    let mut detected_system = None;
    let commands: BuildCommands = if let Some(config_path) = command_file {
        if !config_args.is_empty() {
            return Err("--configure-arg cannot be combined with --commands".to_owned());
        }
        if !build_targets.is_empty() || test_task.is_some() {
            return Err("--recipe and --test-task cannot be combined with --commands".to_owned());
        }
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
            return Err("BitBake uses its initialized build directory; use --project instead of --target".to_owned());
        }
        if system == BuildSystem::Conan && !configure_only && !project.join("conanfile.py").is_file() {
            return Err("Conan builds require conanfile.py; for conanfile.txt use --configure or provide a native build via --commands".to_owned());
        }
        let target = select_target(&project, system, target, isolated)?;
        setup_marker = system.setup_marker(&project, &target);
        let mut config = BuildConfig::new(&project, target);
        config.setup_args = config_args;
        config.build_targets = build_targets;
        config.test_task = test_task;
        system.commands_with_config(&config)?
    };
    let environment = ExecutionEnvironment::resolve(&project, environment_mode, pixi_env.as_deref())?;
    let commands = environment.wrap(commands)?;
    if !json && !configure_only {
        match detected_system {
            Some(system) => println!("## [BLT] Build system: {system:?}"),
            None => println!("## [BLT] Build system: Custom"),
        }
        println!("## [BLT] Environment: {environment}");
    }
    if configure_only {
        let setup = commands.setup.as_ref()
            .ok_or("--configure requires a configured setup command")?;
        let output = build_wrapper::process::execute(setup, &project)
            .map_err(|err| format!("cannot launch configure command {:?} {:?} in {}: {err}", setup.program, setup.args, project.display()))?;
        if json {
            let report = serde_json::json!({
                "command": setup,
                "exit_code": output.status.code(),
                "success": output.status.success(),
                "stdout": String::from_utf8_lossy(&output.stdout),
                "stderr": String::from_utf8_lossy(&output.stderr),
            });
            println!("{}", serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?);
        } else {
            use std::io::Write;
            std::io::stdout().write_all(&output.stdout).map_err(|err| err.to_string())?;
            std::io::stderr().write_all(&output.stderr).map_err(|err| err.to_string())?;
        }
        return Ok(output.status.success());
    }
    let mut runner = BltRunner::new(&project, commands);
    runner.setup_mode = setup_mode;
    runner.setup_marker = setup_marker;
    let report = runner.run().map_err(|e| e.to_string())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?);
    } else {
        print_report(&report, &project);
    }
    Ok(report.succeeded())
}

fn print_report(report: &build_wrapper::result::RunReport, project: &Path) {
    for result in &report.stages {
        println!("## [BLT] {:?}: {:?}", result.stage, result.status);
        if !result.stdout.is_empty() {
            print!("{}", result.stdout);
            if !result.stdout.ends_with('\n') { println!(); }
        }
        if !result.stderr.is_empty() {
            eprint!("{}", result.stderr);
            if !result.stderr.ends_with('\n') { eprintln!(); }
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
}

fn select_target(project: &Path, system: BuildSystem, explicit: Option<PathBuf>, isolated: bool) -> Result<PathBuf, String> {
    if let Some(target) = explicit {
        return Ok(target);
    }
    let supported = matches!(system, BuildSystem::Cargo | BuildSystem::Cmake | BuildSystem::Meson);
    if !supported && isolated {
        return Err(format!("isolated build directory is not supported for {system:?}"));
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
        return Err("isolated builds require a source directory below HOME, outside .products".to_owned());
    }
    Ok(system.default_target_dir(project))
}

fn discover(root: &Path) -> Result<Vec<(PathBuf, BuildSystem)>, String> {
    let root = root.canonicalize()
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
        let entries = fs::read_dir(&dir)
            .map_err(|e| format!("cannot scan {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot scan {}: {e}", dir.display()))?;
            let kind = entry.file_type().map_err(|e| format!("cannot inspect {}: {e}", entry.path().display()))?;
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if matches!(name.to_str(), Some(".products" | ".git" | ".lake" | ".pixi" | "target" | "build" | "node_modules")) {
                continue;
            }
            pending.push(entry.path());
        }
    }
    projects.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(projects)
}

fn run_recursive(root: &Path, setup_mode: SetupMode, json: bool, isolated: bool, environment_mode: EnvironmentMode, pixi_env: Option<&str>) -> Result<bool, String> {
    let projects = discover(root)?;
    if projects.is_empty() {
        return Err(format!("no buildable projects found in {}", root.display()));
    }
    let mut reports = Vec::new();
    let mut failed = 0;
    let total = projects.len();
    for (index, (project, system)) in projects.into_iter().enumerate() {
        if !json {
            println!("## [recursive {}/{}] {} ({:?})", index + 1, total, project.display(), system);
        }
        let target = match select_target(&project, system, None, isolated) {
            Ok(target) => target,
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
        let commands = ExecutionEnvironment::resolve(&project, environment_mode, pixi_env)
            .and_then(|environment| {
                if !json {
                    println!("## [BLT] Environment: {environment}");
                }
                environment.wrap(system.commands(&project, &target))
            });
        let commands = match commands {
            Ok(commands) => commands,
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
        runner.setup_mode = setup_mode;
        runner.setup_marker = system.setup_marker(&project, &target);
        match runner.run() {
            Ok(report) => {
                let success = report.succeeded();
                if !success { failed += 1; }
                if json {
                    reports.push(serde_json::json!({"project": project, "system": system, "success": success, "report": report}));
                } else {
                    print_report(&report, &project);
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
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({
            "projects": reports, "total": total, "failed": failed, "success": failed == 0
        })).map_err(|e| e.to_string())?);
    } else {
        println!("## [recursive] {} succeeded, {} failed", total - failed, failed);
    }
    Ok(failed == 0)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod isolated_tests {
    use super::*;

    #[test]
    fn explicit_target_takes_precedence() {
        let target = PathBuf::from("custom");
        assert_eq!(select_target(Path::new("/"), BuildSystem::Cargo, Some(target.clone()), false).unwrap(), target);
    }

    #[test]
    fn unsupported_isolation_is_rejected() {
        assert!(select_target(Path::new("/"), BuildSystem::Make, None, true).is_err());
    }

    #[test]
    fn outside_home_uses_default_or_rejects_isolation() {
        assert_eq!(select_target(Path::new("/"), BuildSystem::Cargo, None, false).unwrap(), PathBuf::from("target"));
        assert!(select_target(Path::new("/"), BuildSystem::Cargo, None, true).is_err());
    }

    #[test]
    fn isolated_path_is_mirrored_and_reused() {
        let Some(home) = env::var_os("HOME").and_then(|h| PathBuf::from(h).canonicalize().ok()) else { return; };
        let relative = PathBuf::from(format!("build-wrapper-isolation-test-{}", std::process::id())).join("nested/project");
        let project = home.join(&relative);
        let product = home.join(".products").join(&relative);
        assert_eq!(select_target(&project, BuildSystem::Cargo, None, true).unwrap(), product);
        assert_eq!(select_target(&project, BuildSystem::Cargo, None, false).unwrap(), PathBuf::from("target"));
        fs::create_dir_all(&product).unwrap();
        let actual = select_target(&project, BuildSystem::Cargo, None, false);
        fs::remove_dir_all(home.join(".products").join(relative.components().next().unwrap().as_os_str())).unwrap();
        assert_eq!(actual.unwrap(), product);
    }
}
