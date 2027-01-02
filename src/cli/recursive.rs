// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use super::args::Options;
use super::pipeline::execute;
use super::plan::prepare_recursive;
use super::report::set_report;
use crate::bs::project::discover;
use std::path::Path;

pub(super) fn run_recursive(root: &Path, options: &Options) -> Result<bool, String> {
    let json = options.structured();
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
        let prepared = prepare_recursive(&project, system, options);
        let plan = match prepared {
            Ok(plan) => plan,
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
        match execute(&plan, options) {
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
        set_report(&serde_json::json!({
            "projects": reports, "total": total, "failed": failed, "success": failed == 0
        }))?;
    } else {
        eprintln!(
            "## [recursive] {} succeeded, {} failed",
            total - failed,
            failed
        );
    }
    Ok(failed == 0)
}
