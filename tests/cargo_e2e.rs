// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod common;

use build_wrapper::{BuildSystem, StageStatus};
use common::{Project, assert_build_fails, assert_pass, run, toolchain};
use std::process::Command;

#[test]
fn rust_cargo_end_to_end() {
    if !toolchain("Cargo/Rust", &["cargo", "rustc"]) {
        return;
    }
    if !Command::new("cargo")
        .args(["clippy", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        if std::env::var_os("BUILD_WRAPPER_E2E_REQUIRED").is_some() {
            panic!("Cargo/Rust: cargo-clippy is required");
        }
        eprintln!("SKIP Cargo/Rust: cargo-clippy is unavailable");
        return;
    }
    let project = Project::new("cargo");
    let first = run(&project.0, BuildSystem::Cargo);
    assert_pass(&first);
    assert_eq!(first.stages[2].status, StageStatus::Succeeded);
    assert_eq!(first.stages[3].status, StageStatus::Succeeded);
    project.use_broken_sources("cargo");
    let broken = run(&project.0, BuildSystem::Cargo);
    assert_build_fails(&broken);
    let diagnostics = &broken.first_failure().unwrap().diagnostics;
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code.as_deref() == Some("E0425"))
        .expect("rustc diagnostic missing");
    assert_eq!(
        diagnostic.file.as_deref(),
        Some(project.0.join("src/lib.rs").canonicalize().unwrap().as_path())
    );
    assert_eq!(diagnostic.line, Some(1));
    assert_eq!(diagnostic.severity, "error");
    assert!(!diagnostic.dependencies.complete);
    assert!(diagnostic.file.as_ref().unwrap().is_absolute());
}
