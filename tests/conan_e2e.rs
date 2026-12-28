// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#[allow(dead_code)]
mod common;

use build_wrapper::{BltRunner, BuildSystem, Stage, StageStatus};
use common::{Project, assert_build_fails, assert_pass, toolchain};
use std::process::Command;

#[test]
fn conan2_end_to_end() {
    if !toolchain("Conan 2/CMake", &["conan", "cmake", "c++"]) {
        return;
    }
    let version = Command::new("conan").arg("--version").output().unwrap();
    assert!(
        String::from_utf8_lossy(&version.stdout).contains("Conan version 2."),
        "Conan 2 required"
    );
    let project = Project::new("conan");
    let home = project.0.join("conan-home");
    let output = Command::new("conan")
        .args(["profile", "detect"])
        .env("CONAN_HOME", &home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(BuildSystem::detect(&project.0), Some(BuildSystem::Conan));
    let mut commands = BuildSystem::Conan.commands(&project.0, std::path::Path::new("build"));
    for command in [&mut commands.setup, &mut commands.build]
        .into_iter()
        .flatten()
    {
        command
            .env
            .insert("CONAN_HOME".into(), home.to_string_lossy().into_owned());
    }
    let runner = BltRunner::new(&project.0, commands);
    let first = runner.run().unwrap();
    assert_pass(&first);
    assert_eq!(first.stages[0].status, StageStatus::Succeeded);
    project.use_broken_sources("conan");
    let failed = runner.run().unwrap();
    assert_build_fails(&failed);
    common::assert_cpp_diagnostic(&project.0, &failed);
    assert_eq!(failed.first_failure().unwrap().stage, Stage::Build);
}
