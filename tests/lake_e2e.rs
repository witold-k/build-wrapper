// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod common;

use build_wrapper::{BuildSystem, StageStatus};
use common::{Project, assert_build_fails, assert_pass, run, toolchain};

#[test]
fn lean_lake_end_to_end() {
    if !toolchain("Lean/Lake", &["lake", "lean"]) {
        return;
    }
    // Elan shims can exist even when no Lean toolchain has been configured.
    if !["lake", "lean"].iter().all(|tool| {
        std::process::Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }) {
        if std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_some() {
            panic!("Lean/Lake: a configured Lean toolchain is required");
        }
        eprintln!("SKIP Lean/Lake: no usable Lean toolchain");
        return;
    }
    let project = Project::new("lake");
    let first = run(&project.0, BuildSystem::Lake);
    assert_pass(&first);
    assert_eq!(first.stages[0].status, StageStatus::Skipped);
    assert_eq!(first.stages[3].status, StageStatus::Skipped);
    project.use_broken_sources("lake");
    assert_build_fails(&run(&project.0, BuildSystem::Lake));
}
