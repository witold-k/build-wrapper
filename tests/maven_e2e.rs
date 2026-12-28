// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod common;

use build_wrapper::{BuildSystem, StageStatus};
use common::{Project, assert_build_fails, assert_pass, run, toolchain};

#[test]
fn java_maven_end_to_end() {
    if !toolchain("Maven/Java", &["mvn", "java", "javac"]) {
        return;
    }
    let project = Project::new("maven");
    let first = run(&project.0, BuildSystem::Maven);
    assert_pass(&first);
    assert_eq!(first.stages[3].status, StageStatus::Succeeded);
    assert!(
        project
            .0
            .join("target/classes/example/Main.class")
            .is_file()
    );
    project.use_broken_sources("maven");
    let broken = run(&project.0, BuildSystem::Maven);
    assert_build_fails(&broken);
    let diagnostic = broken.first_failure().unwrap().diagnostics.iter()
        .find(|diagnostic| diagnostic.language == build_wrapper::diagnostics::DiagnosticLanguage::Java
            && diagnostic.severity == "error")
        .expect("javac diagnostic missing");
    assert_eq!(diagnostic.file, Some(project.0.join("src/main/java/example/Main.java").canonicalize().unwrap()));
    assert!(diagnostic.line.is_some());
    assert!(!diagnostic.dependencies.complete);
}
