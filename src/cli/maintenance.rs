// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::args::Options;
use super::cache_control::{invalidate_cache, invalidate_selected_cache};
use super::plan::{recover_environment, resolve_environment};
use super::progress;
use super::report::{finish, print_stage_result};
use super::vc::{git_latest, git_mrproper, vc_system::VcSystem};
use crate::bs::project::select_target;
use crate::{BuildSystem, RunReport, Stage, StageResult, StageStatus};

pub(super) enum UpdateOutcome {
    NotRequested,
    Succeeded(Box<StageResult>),
    Failed(RunReport),
}

pub(super) fn update_project(options: &Options) -> Result<UpdateOutcome, String> {
    let latest = options.latest;
    if !latest && options.update.is_none() {
        return Ok(UpdateOutcome::NotRequested);
    }
    let project = options.project.as_path();
    let json = options.json();
    let output_mode = options.output_mode;
    let system_name = &options.system_name;
    let vc_system_name = &options.vc_system_name;
    let environment_mode = options.environment_mode;
    let pixi_env = &options.pixi_env;
    let pixi_manifest = &options.pixi_manifest;
    let target = &options.target;
    let isolated = options.isolated;
    let install = options.install;
    let result = if latest {
        if VcSystem::detect(project) != Some(VcSystem::Git) {
            return Err("--latest requires a Git working copy".into());
        }
        if !json {
            progress::emit(format_args!("Version control: Git"));
            progress::emit(format_args!("Latest: Running"));
        }
        git_latest::latest_with_output(project, output_mode)
    } else {
        let remote = options.update.as_ref().expect("update or latest requested");
        let vc = match vc_system_name.as_deref() {
            Some(name) => VcSystem::parse(name)
                .ok_or_else(|| format!("unsupported version control system: {name}"))?,
            None => VcSystem::detect(project)
                .ok_or("cannot detect version control system; use --vc-system with --update")?,
        };
        if !json {
            progress::emit(format_args!("Version control: {vc:?}"));
            progress::emit(format_args!("Update: Running"));
        }
        vc.update_with_output(project, remote.as_deref(), output_mode)
    };
    if !json {
        print_stage_result(&result, project);
    }
    if !result.succeeded() {
        invalidate_cache(project);
        if let Some(system) = system_name
            .as_deref()
            .and_then(BuildSystem::parse)
            .or_else(|| BuildSystem::detect(project))
            && let Ok(environment) = resolve_environment(
                project,
                environment_mode,
                pixi_env.as_deref(),
                pixi_manifest.as_deref(),
            )
            && let Ok(mut selected) =
                select_target(project, system, target.clone(), isolated, &environment)
        {
            if install && system == BuildSystem::Conan && target.is_none() {
                selected = selected.join("install-release");
            }
            invalidate_selected_cache(project, system, &selected);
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
                diagnostics: Vec::new(),
                duration_ms: 0,
                error: None,
            };
            if !json {
                print_stage_result(&result, project);
            }
            report.stages.push(result);
        }
        return Ok(UpdateOutcome::Failed(report));
    }
    Ok(UpdateOutcome::Succeeded(Box::new(result)))
}

pub(super) fn clean_project(options: &Options) -> Result<bool, String> {
    let project = options.project.as_path();
    let mrproper = options.mrproper;
    let system_name = &options.system_name;
    let target = options.target.clone();
    let isolated = options.isolated;
    let build_targets = &options.build_targets;
    let environment_mode = options.environment_mode;
    let pixi_env = &options.pixi_env;
    let pixi_manifest = &options.pixi_manifest;
    let output_mode = options.output_mode;
    let json = options.json();
    invalidate_cache(project);
    let root = if mrproper {
        Some(git_mrproper::repository_root(project)?)
    } else {
        None
    };
    let system = system_name
        .as_deref()
        .and_then(BuildSystem::parse)
        .or_else(|| BuildSystem::detect(project));
    if system.is_none() && (!mrproper || target.is_some() || isolated || !build_targets.is_empty())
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
            Some(BuildSystem::Cargo | BuildSystem::Cmake | BuildSystem::Meson | BuildSystem::Conan | BuildSystem::Autotools)
        )
    {
        return Err(format!(
            "--target cannot relocate {system:?} outputs for cleaning"
        ));
    }
    if isolated
        && !matches!(
            system,
            Some(BuildSystem::Cargo | BuildSystem::Cmake | BuildSystem::Meson | BuildSystem::Autotools)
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
            project,
            environment_mode,
            pixi_env.as_deref(),
            pixi_manifest.as_deref(),
        )?;
        recover_environment(project, &environment)?;
        let target = select_target(project, system, target, isolated, &environment)?;
        if !json {
            progress::emit(format_args!(
                "Build system: {system:?}, Environment: {environment}"
            ));
        }
        crate::clean::clean_with_observer(
            system,
            project,
            &target,
            build_targets,
            &environment,
            output_mode,
            |event| match event {
                crate::clean::CleanProgress::Running => progress::emit(format_args!("Clean: Running")),
                crate::clean::CleanProgress::Removed(path) => eprintln!("Cleaned output directory: {}", path.display()),
            },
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
            diagnostics: Vec::new(),
            duration_ms: 0,
            error: Some(error),
        }),
        Err(error) => return Err(error),
    }
    if !json {
        for stage in &stages {
            print_stage_result(stage, project);
        }
    }
    // --mrproper explicitly requests source reset even if a backend
    // is missing or its clean command fails. Retain the failed stage.
    if let Some(root) = root {
        if !json {
            progress::emit(format_args!("Mrproper: Running"));
        }
        let stage = git_mrproper::mrproper_with_output(&root, output_mode);
        if !json {
            print_stage_result(&stage, &root);
        }
        stages.push(stage);
        // A tracked or restored cache receipt must not survive mrproper.
        invalidate_cache(project);
    }
    let report = RunReport { stages };
    finish(&report, json)
}
