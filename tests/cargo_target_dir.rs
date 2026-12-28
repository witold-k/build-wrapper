// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::{BuildSystem, ExecutionEnvironment, RunReport};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "build-wrapper-cargo-target-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("member/src")).unwrap();
        fs::create_dir(root.join("cargo-home")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = ['member']\nresolver = '2'\n",
        )
        .unwrap();
        fs::write(
            root.join("member/Cargo.toml"),
            "[package]\nname = 'target-example'\nversion = '0.1.0'\nedition = '2021'\n",
        )
        .unwrap();
        fs::write(root.join("member/src/lib.rs"), "pub fn example() {}\n").unwrap();
        Self(root.canonicalize().unwrap())
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
        command
            .current_dir(self.0.join("member"))
            .env("CARGO_HOME", self.0.join("cargo-home"))
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .args(["--json"]);
        command
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_target(output: Output, expected: &Path) {
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    for stage in &report.stages[1..] {
        let command = stage.command.as_ref().unwrap();
        let target = command
            .args
            .iter()
            .position(|arg| arg == "--target-dir")
            .unwrap();
        assert_eq!(Path::new(&command.args[target + 1]), expected);
    }
    assert!(expected.is_dir());
}

#[test]
fn cargo_workspace_config_environment_and_explicit_targets() {
    let workspace = Workspace::new();
    let mut command = workspace.cli();
    command.args(["--environment", "native"]);
    let output = command.output().unwrap();
    assert_target(output, &workspace.0.join("target"));
    assert!(!workspace.0.join("member/target").exists());

    fs::create_dir(workspace.0.join(".cargo")).unwrap();
    fs::write(
        workspace.0.join(".cargo/config.toml"),
        "[build]\ntarget-dir = 'configured output'\n",
    )
    .unwrap();
    assert_target(
        command.output().unwrap(),
        &workspace.0.join("configured output"),
    );

    let from_env = workspace.0.join("environment output");
    command.env("CARGO_TARGET_DIR", &from_env);
    assert_target(command.output().unwrap(), &from_env);

    let explicit = workspace.0.join("explicit output");
    command.arg("--target").arg(&explicit);
    assert_target(command.output().unwrap(), &explicit);
}

#[test]
fn rust_api_resolves_cargo_metadata_and_reports_errors() {
    let workspace = Workspace::new();
    let project = workspace.0.join("member");
    let target = BuildSystem::Cargo
        .resolve_default_target_dir(&project, &ExecutionEnvironment::Native)
        .unwrap();
    assert!(target.is_absolute());
    assert_eq!(BuildSystem::Cargo.default_target_dir(&project), target);
    let invalid = workspace.0.join("invalid");
    fs::create_dir(&invalid).unwrap();
    // Place an invalid manifest here so Cargo cannot resolve its own metadata.
    fs::write(invalid.join("Cargo.toml"), "not a manifest").unwrap();
    assert!(
        BuildSystem::Cargo
            .resolve_default_target_dir(&invalid, &ExecutionEnvironment::Native)
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn metadata_uses_pixi_environment_and_explicit_target_skips_probe() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = Workspace::new();
    fs::write(workspace.0.join("pixi.toml"), "").unwrap();
    let pixi = workspace.0.join("fake-pixi");
    fs::write(
        &pixi,
        r#"#!/bin/sh
[ "$1" = run ] && [ -f "$3" ] && [ "$4" = --executable ] || exit 98
shift 4
[ "$1" = --environment ] && [ "$2" = dev ] || exit 97
shift 2
[ "$1" = -- ] || exit 96
shift
printf '%s\n' "$2" >> "$CALLS"
export CARGO_TARGET_DIR="$PIXI_TARGET"
exec "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&pixi, fs::Permissions::from_mode(0o755)).unwrap();
    let target = workspace.0.join("pixi output");
    let calls = workspace.0.join("calls");
    let mut command = workspace.cli();
    command
        .args(["--environment", "pixi", "--pixi-env", "dev"])
        .env("PIXI_BIN", &pixi)
        .env("PIXI_TARGET", &target)
        .env("CALLS", &calls);
    assert_target(command.output().unwrap(), &target);
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "metadata\nbuild\nclippy\ntest\n"
    );

    fs::write(&calls, "").unwrap();
    let explicit = workspace.0.join("explicit output");
    command.arg("--target").arg(&explicit);
    assert_target(command.output().unwrap(), &explicit);
    assert_eq!(fs::read_to_string(&calls).unwrap(), "build\nclippy\ntest\n");
}

#[cfg(unix)]
#[test]
fn malformed_metadata_fails_without_building_or_guessing_target() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = Workspace::new();
    let bin = workspace.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let cargo = bin.join("cargo");
    fs::write(&cargo, "#!/bin/sh\nif [ \"$1\" = metadata ]; then printf '{}'; else echo unexpected-build > unexpected; fi\n").unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let output = workspace
        .cli()
        .args(["--environment", "native"])
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stderr.is_empty(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["error"].as_str().unwrap().contains("target_directory"));
    assert!(!workspace.0.join("member/unexpected").exists());
}

#[test]
fn recursive_cargo_builds_use_the_workspace_target_directory() {
    let workspace = Workspace::new();
    let target = workspace.0.join("shared output");
    let output = workspace
        .cli()
        .current_dir(&workspace.0)
        .env("CARGO_TARGET_DIR", &target)
        .args(["--environment", "native", "--recursive"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["total"], 2);
    for project in report["projects"].as_array().unwrap() {
        let result: RunReport = serde_json::from_value(project["report"].clone()).unwrap();
        for stage in &result.stages[1..] {
            let cmd = stage.command.as_ref().unwrap();
            let index = cmd
                .args
                .iter()
                .position(|arg| arg == "--target-dir")
                .unwrap();
            assert_eq!(Path::new(&cmd.args[index + 1]), target);
        }
    }
}

#[test]
fn clean_removes_real_cargo_configured_workspace_target() {
    let workspace = Workspace::new();
    let configured = workspace.0.join("configured output");
    fs::create_dir(workspace.0.join(".cargo")).unwrap();
    fs::write(
        workspace.0.join(".cargo/config.toml"),
        "[build]\ntarget-dir = 'configured output'\n",
    )
    .unwrap();
    let mut command = workspace.cli();
    command.args(["--environment", "native"]);
    assert_target(command.output().unwrap(), &configured);
    let output = command.arg("--clean").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages.len(), 1);
    assert_eq!(report.stages[0].stage, build_wrapper::Stage::Clean);
    assert_eq!(
        report.stages[0].command.as_ref().unwrap().args,
        ["clean", "--target-dir", configured.to_str().unwrap()]
    );
    assert!(!configured.exists());
    assert!(workspace.0.join("member/src/lib.rs").exists());
}
