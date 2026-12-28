// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::args::{Options, usage};
use super::{maintenance, pipeline, plan, recursive, report};
use crate::MuxSystem;
use std::env;

pub(super) fn run(clipboard: &mut Option<Option<MuxSystem>>) -> Result<bool, String> {
    let Some(mut options) = Options::parse(env::args().skip(1))? else {
        print!("{}", usage());
        return Ok(true);
    };
    if options.clipboard_only {
        let mux = options
            .mux_system_name
            .as_deref()
            .map(|name| {
                MuxSystem::parse(name).ok_or_else(|| format!("unsupported multiplexer: {name}"))
            })
            .transpose()?;
        *clipboard = Some(mux);
        if !options.clipboard_conflict {
            return Ok(true);
        }
    } else if options.mux_system_name.is_some() {
        return Err("--mux-system requires --cb".into());
    }
    if let Some(root) = &options.recursive {
        options.validate_recursive()?;
        return recursive::run_recursive(root, &options);
    }
    options.project = options.project.canonicalize().map_err(|e| {
        format!(
            "invalid project directory {}: {e}",
            options.project.display()
        )
    })?;
    options.validate_single()?;
    run_single(&options)
}

fn run_single(options: &Options) -> Result<bool, String> {
    // Update before discovering the build system, setup marker or environment:
    // a pull can change any of those project inputs.
    let update_result = match maintenance::update_project(options)? {
        maintenance::UpdateOutcome::NotRequested => None,
        maintenance::UpdateOutcome::Succeeded(result) => Some(*result),
        maintenance::UpdateOutcome::Failed(report) => {
            return report::finish(&report, options.json());
        }
    };
    if options.clean || options.mrproper {
        return maintenance::clean_project(options);
    }
    let plan = plan::prepare_build(options)?;
    let staged_configure = options.configure_only && plan.runner.prepare.is_some();
    if !options.json() && (!options.configure_only || staged_configure) {
        report::print_build_system(plan.system, &plan.environment);
    }
    if options.configure_only && !staged_configure {
        return pipeline::run_configure(&plan.runner, options.output_mode);
    }
    let mut report = pipeline::execute(&plan, options)?;
    if let Some(result) = update_result {
        report.stages.insert(0, result);
    }
    report::finish(&report, options.json())
}
