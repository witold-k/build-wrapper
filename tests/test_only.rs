// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

#[allow(dead_code)]
mod common;

use build_wrapper::{RunReport, Stage};
use common::Project;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

fn run(project: &Project, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&project.0)
        .env("PATH", project.0.canonicalize().unwrap())
        .args(["--test", "--json", "--environment", "native"])
        .args(args)
        .output()
        .unwrap()
}

fn stub(project: &Project, program: &str) {
    let path = project.0.join(program);
    fs::write(&path, "#!/bin/sh\necho \"$@\" >> calls\necho \"$@\"\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn check(output: Output, expected: &str) {
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages.len(), 1);
    let result = &report.stages[0];
    assert_eq!(result.stage, Stage::Test);
    assert_eq!(result.stdout.trim(), expected);
}

#[test]
fn explicit_test_always_runs_only_the_native_command() {
    let project = Project::new("conan");
    let dir = project.0.canonicalize().unwrap().join("out");
    for (system, program, expected) in [
        ("cargo", "cargo", format!("test --target-dir {} --message-format=json", dir.display())),
        ("cmake", "ctest", format!("--test-dir {} --output-on-failure --no-tests=error", dir.display())),
        ("maven", "mvn", "test".into()),
        ("make", "make", "test".into()),
        ("just", "just", "test".into()),
        ("lake", "lake", "test".into()),
    ] {
        stub(&project, program);
        for _ in 0..2 {
            check(run(&project, &["--system", system, "--target", "out"]), &expected);
        }
    }
    assert_eq!(fs::read_to_string(project.0.join("calls")).unwrap().lines().count(), 12);
}

#[test]
fn conan_uses_existing_native_build_without_bootstrap() {
    let project = Project::new("conan");
    stub(&project, "meson");
    stub(&project, "ctest");
    let root = project.0.canonicalize().unwrap().join("out");
    let args = ["--target", "out"];
    assert_eq!(run(&project, &args).status.code(), Some(2));
    let info = root.join("meson/meson-info");
    fs::create_dir_all(&info).unwrap();
    let inventory = info.join("intro-tests.json");
    fs::write(&inventory, "[]").unwrap();
    assert_eq!(run(&project, &args).status.code(), Some(2));
    fs::write(&inventory, "[{}]").unwrap();
    check(run(&project, &args), &format!("test -C {}/meson --no-rebuild --print-errorlogs", root.display()));
    let cmake = root.join("build/Release");
    fs::create_dir_all(&cmake).unwrap();
    fs::write(cmake.join("CTestTestfile.cmake"), "").unwrap();
    assert_eq!(run(&project, &args).status.code(), Some(2));
    fs::remove_file(inventory).unwrap();
    check(run(&project, &args), &format!("--test-dir {} --output-on-failure --no-tests=error", cmake.display()));
}

#[test]
fn custom_test_needs_no_build_and_propagates_failure() {
    let project = Project::new("conan");
    fs::write(project.0.join("commands.json"), r#"{"test":{"program":"/bin/sh","args":["-c","exit 7"]}}"#).unwrap();
    let output = run(&project, &["--commands", "commands.json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages[0].exit_code, Some(7));
}

#[test]
fn configured_meson_tests_run_directly_and_through_conan() {
    if !common::toolchain("Meson", &["meson", "ninja"]) {
        return;
    }
    let project = Project::new("conan");
    fs::write(
        project.0.join("meson.build"),
        "project('test-only')\ntest('smoke', find_program('sh'), args: ['-c', 'exit 0'])\n",
    )
    .unwrap();
    let setup = Command::new("meson")
        .current_dir(&project.0)
        .args(["setup", "out/meson"])
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");

    for args in [
        &["--target", "out"][..],
        &["--system", "meson", "--target", "out/meson"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&project.0)
            .args(["--test", "--json", "--environment", "native"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.stages.len(), 1);
        assert_eq!(report.stages[0].stage, Stage::Test);
        assert!(report.stages[0].stdout.contains("smoke"));
    }
}
