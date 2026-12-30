// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

mod common;

use build_wrapper::{BuildSystem, StageStatus};
use common::{Project, assert_build_fails, assert_pass, run, toolchain};

#[test]
fn cpp_meson_end_to_end() {
    if !toolchain("Meson/C++", &["meson", "ninja", "c++"]) {
        return;
    }
    let project = Project::new("meson");
    let first = run(&project.0, BuildSystem::Meson);
    assert_pass(&first);
    assert_eq!(first.stages[0].status, StageStatus::Succeeded);
    assert_eq!(first.stages[3].status, StageStatus::Succeeded);
    assert_eq!(first.stages[2].status, StageStatus::Skipped);
    let second = run(&project.0, BuildSystem::Meson);
    assert_pass(&second);
    assert_eq!(second.stages[0].status, StageStatus::Skipped);
    project.use_broken_sources("meson");
    let failed = run(&project.0, BuildSystem::Meson);
    assert_build_fails(&failed);
    common::assert_cpp_diagnostic(&project.0, &failed);
}

#[cfg(unix)]
#[test]
fn meson_lint_is_separate_and_test_does_not_repeat_build() {
    if !toolchain("Meson/C++", &["meson", "ninja", "c++", "sh"]) {
        return;
    }
    let project = Project::new("meson");
    let meson_file = project.0.join("meson.build");
    let base = std::fs::read_to_string(&meson_file).unwrap();
    let build_script = r#"
sh = find_program('sh')
counted = custom_target('counted-build',
  output: 'build.stamp',
  command: [sh, '-c', 'echo build >> calls; touch "$1"', 'sh', '@OUTPUT@'],
  build_always_stale: true,
  build_by_default: true)
test('counted-test', sh, args: ['-c', 'echo test >> calls'], depends: counted)
"#;
    let lint_script = r#"
run_target('lint', command: [sh, '-c', 'echo lint >> calls'])
"#;
    std::fs::write(&meson_file, format!("{base}{build_script}{lint_script}")).unwrap();
    let calls = project.0.join("build/calls");
    let report = run(&project.0, BuildSystem::Meson);
    assert_pass(&report);
    assert_eq!(report.stages[2].status, StageStatus::Succeeded);
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "build\nlint\ntest\n"
    );

    // An incremental build still runs the stale target only once.
    std::fs::write(&calls, "").unwrap();
    let report = run(&project.0, BuildSystem::Meson);
    assert_pass(&report);
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "build\nlint\ntest\n"
    );

    // A changed target must be discovered after Meson regenerates.
    std::fs::write(&calls, "").unwrap();
    std::fs::write(&meson_file, format!("{base}{build_script}")).unwrap();
    let report = run(&project.0, BuildSystem::Meson);
    assert_pass(&report);
    assert_eq!(report.stages[2].status, StageStatus::Skipped);
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "build\ntest\n");

    // A failed lint prevents the test stage.
    std::fs::write(&calls, "").unwrap();
    std::fs::write(
        &meson_file,
        format!("{base}{build_script}\nrun_target('lint', command: [sh, '-c', 'exit 1'])\n"),
    )
    .unwrap();
    let report = run(&project.0, BuildSystem::Meson);
    assert_eq!(report.stages[1].status, StageStatus::Succeeded);
    assert_eq!(report.stages[2].status, StageStatus::Failed);
    assert_eq!(report.stages[3].status, StageStatus::NotRun);
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "build\n");
}

#[test]
fn meson_test_stage_requires_registered_tests() {
    if !toolchain("Meson/C++", &["meson", "ninja", "c++"]) {
        return;
    }
    let project = Project::new("meson");
    let meson_file = project.0.join("meson.build");
    std::fs::write(
        &meson_file,
        "project('wrapper_e2e', 'cpp')\nexample = executable('example', 'main.cpp')\n",
    )
    .unwrap();
    let no_tests = run(&project.0, BuildSystem::Meson);
    assert_pass(&no_tests);
    assert_eq!(no_tests.stages[3].status, StageStatus::Skipped);

    std::fs::write(
        &meson_file,
        "project('wrapper_e2e', 'cpp')\nexample = executable('example', 'main.cpp')\ntest('example', example)\n",
    )
    .unwrap();
    let with_tests = run(&project.0, BuildSystem::Meson);
    assert_pass(&with_tests);
    assert_eq!(with_tests.stages[3].status, StageStatus::Succeeded);
}

#[test]
fn cli_recovers_a_moved_native_meson_build() {
    if !toolchain("Meson/C++", &["meson", "ninja", "c++"]) {
        return;
    }
    use std::{fs, process::Command};

    let mut project = Project::new("meson");
    let run = |project: &std::path::Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(project)
            .args(["--system", "meson", "--environment", "native", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let first = run(&project.0, &[]);
    assert!(first.status.success(), "{first:?}");
    fs::write(project.0.join("build/stale-sentinel"), "old output").unwrap();
    let moved = project.0.with_extension("moved");
    fs::rename(&project.0, &moved).unwrap();
    project.0 = moved;

    // --no-setup must not delete an existing build that it cannot recreate.
    let skipped = run(&project.0, &["--no-setup"]);
    assert!(
        project.0.join("build/stale-sentinel").exists(),
        "{skipped:?}"
    );

    let recovered = run(&project.0, &[]);
    assert!(recovered.status.success(), "{recovered:?}");
    let json: serde_json::Value = serde_json::from_slice(&recovered.stdout).unwrap();
    let report: build_wrapper::RunReport = serde_json::from_value(json.clone()).unwrap();
    assert_pass(&report);
    assert_eq!(report.stages[0].status, StageStatus::Succeeded);
    assert!(
        json["debug"]
            .as_str()
            .unwrap()
            .contains("Meson: Removed relocated build directory")
    );
    assert!(!project.0.join("build/stale-sentinel").exists());
    fs::write(project.0.join("build/healthy-sentinel"), "preserve").unwrap();
    let next = run(&project.0, &[]);
    assert!(next.status.success(), "{next:?}");
    assert!(project.0.join("build/healthy-sentinel").is_file());
}
