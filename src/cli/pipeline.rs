// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::args::Options;
use super::cache_control::invalidate_selected_cache;
use super::plan::BuildPlan;
use super::progress;
use super::report::{print_json, print_stage_result};
use crate::process::OutputMode;
use crate::{BltRunner, BuildSystem, ExecutionEnvironment, RunReport, Stage};
use std::path::Path;

pub(super) fn execute(plan: &BuildPlan, options: &Options) -> Result<RunReport, String> {
    let runner = &plan.runner;
    let mode = options.output_mode;
    if options.test_only {
        let test = runner.commands.test.as_ref().ok_or(
            "--test requires a test command; use --commands or specify a BitBake --test-task",
        )?;
        if !runner.command_enabled(test)? {
            return Err(
                "--test found no enabled tests; check the configured build directory".into(),
            );
        }
        if mode.is_live() {
            progress::emit(format_args!("Test: Running"));
        }
        let result =
            crate::process::execute_stage_with_output(Stage::Test, test, &runner.project_dir, mode);
        if mode.is_live() {
            print_stage_result(&result, &runner.project_dir);
        }
        return Ok(RunReport {
            stages: vec![result],
        });
    }
    if plan.environment.is_container() && options.debug {
        progress::emit(format_args!("Cache bypassed: container environment"));
    }
    if !plan.environment.is_container()
        && !runner.configure_only
        && let (Some(system), Some(target)) = (plan.system, plan.target.as_deref())
    {
        run_cached_pipeline(
            runner,
            system,
            target,
            &plan.environment,
            mode,
            options.force || plan.force_after_relocation,
            options.debug,
        )
    } else {
        run_pipeline(runner, &runner.project_dir, mode).map_err(|err| err.to_string())
    }
}

pub(super) fn run_configure(runner: &BltRunner, output_mode: OutputMode) -> Result<bool, String> {
    let project = runner.project_dir.as_path();
    let json = !output_mode.is_live();
    let setup = runner
        .commands
        .setup
        .as_ref()
        .ok_or("--configure requires a configured setup command")?;
    let launch_error = |err: &dyn std::fmt::Display| {
        format!(
            "cannot launch configure command {:?} {:?} in {}: {err}",
            setup.program,
            setup.args,
            project.display()
        )
    };
    if !json {
        let output = crate::process::execute_with_output(setup, project, output_mode)
            .map_err(|err| launch_error(&err))?;
        return Ok(output.status.success());
    }
    let result = crate::process::execute_stage_with_output(Stage::Setup, setup, project, output_mode);
    if let Some(error) = &result.error {
        return Err(launch_error(error));
    }
    let mut report = serde_json::json!({
        "command": result.command,
        "exit_code": result.exit_code,
        "success": result.succeeded(),
        "stdout": result.stdout,
        "stderr": result.stderr,
    });
    if !result.diagnostics.is_empty() {
        report["diagnostics"] = serde_json::to_value(&result.diagnostics).map_err(|err| err.to_string())?;
    }
    print_json(&report)?;
    Ok(result.succeeded())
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
    let cache = match crate::cache::ValidationCache::new(runner, system, target, environment) {
        Ok(cache) => cache
            .with_diagnostics(diagnostics)
            .with_progress_observer(&progress::emit),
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
                    progress::emit(format_args!("Nothing to do."));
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
    // Conan profile checking/detection and lazy config initialization can
    // change the effective local configuration before any build occurs.
    // Take the authoritative baseline after these bootstrap stages, but
    // before recipe exports, dependency preparation, setup or compilation.
    let defer_conan_inputs = runner.profile_check.is_some()
        && (system == BuildSystem::Conan || runner.prepare.is_some());
    // Autoreconf may materialize configure, Makefile.in and helper scripts.
    // Establish the source baseline after successful bootstrap, not before.
    let defer_autotools_inputs = system == BuildSystem::Autotools && runner.prepare.is_some();
    let mut before = if defer_conan_inputs || defer_autotools_inputs {
        None
    } else {
        Some(match before {
            Some(input) => Ok(input),
            None => {
                if diagnostics {
                    progress::emit(format_args!("Cache: Fingerprinting build inputs"));
                }
                cache.input_before()
            }
        })
    };
    if let Some(Err(err)) = &before
        && (!json || diagnostics)
    {
        progress::emit(format_args!("Cache input unavailable: {err}"));
    }
    let report = run_pipeline_with(runner, &runner.project_dir, output_mode, |stage| {
        if defer_conan_inputs
            && before.is_none()
            && !matches!(stage, Stage::ProfileCheck | Stage::ProfileDetect)
        {
            if diagnostics {
                progress::emit(format_args!("Cache: Fingerprinting build inputs after Conan bootstrap"));
            }
            let input = cache.input_after_conan_bootstrap();
            if let Err(err) = &input
                && (!json || diagnostics)
            {
                progress::emit(format_args!("Cache input unavailable: {err}"));
            }
            before = Some(input);
        }
        if defer_autotools_inputs && before.is_none() && stage != Stage::Prepare {
            if diagnostics {
                progress::emit(format_args!("Cache: Fingerprinting build inputs after Autotools bootstrap"));
            }
            let input = cache.input_before();
            if let Err(err) = &input && (!json || diagnostics) {
                progress::emit(format_args!("Cache input unavailable: {err}"));
            }
            before = Some(input);
        }
    })
    .map_err(|err| err.to_string())?;
    if report.succeeded()
        && let Some(Ok(before)) = before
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
    run_pipeline_with(runner, project, mode, |_| {})
}

fn run_pipeline_with(
    runner: &BltRunner,
    project: &Path,
    mode: OutputMode,
    mut before_stage: impl FnMut(Stage),
) -> Result<crate::RunReport, crate::BuildError> {
    runner.run_with_output_mode(
        mode,
        |stage| {
            before_stage(stage);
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
