// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod common;

use build_wrapper::{BuildSystem, StageStatus};
use common::{Project, assert_build_fails, assert_pass, run, toolchain};

#[test]
fn cpp_cmake_end_to_end() {
    if !toolchain("CMake/C++", &["cmake", "ninja", "c++", "ctest"]) {
        return;
    }
    let project = Project::new("cmake");
    let first = run(&project.0, BuildSystem::Cmake);
    assert_pass(&first);
    assert_eq!(first.stages[0].status, StageStatus::Succeeded);
    assert_eq!(first.stages[3].status, StageStatus::Succeeded);
    let second = run(&project.0, BuildSystem::Cmake);
    assert_pass(&second);
    assert_eq!(second.stages[0].status, StageStatus::Skipped);
    project.use_broken_sources("cmake");
    let failed = run(&project.0, BuildSystem::Cmake);
    assert_build_fails(&failed);
    common::assert_cpp_diagnostic(&project.0, &failed);
}
