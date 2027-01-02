// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{RunReport, Stage, StageStatus};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    project: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "build-wrapper-clean-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        let root = root.canonicalize().unwrap();
        Self {
            project: root.join("project"),
            root,
        }
    }

    fn file(&self, path: &str) {
        let path = self.project.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "sentinel").unwrap();
    }

    fn tool(&self, name: &str, body: &str) {
        let path = self.root.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut path = vec![self.root.join("bin")];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&self.project)
            .env("HOME", &self.root)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("CONFIGURED_TARGET", self.root.join("configured target"))
            .args(["--clean", "--json", "--environment", "native"])
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn report(output: Output, success: bool) -> RunReport {
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{output:?}"
    );
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.succeeded(), success);
    assert_eq!(report.stages.len(), 1);
    assert_eq!(report.stages[0].stage, Stage::Clean);
    report
}

#[test]
fn cargo_uses_configured_explicit_and_isolated_targets() {
    let f = Fixture::new();
    f.file("Cargo.toml");
    f.file("target/keep");
    f.tool(
        "cargo",
        r#"
case "$1" in
metadata) printf '{"target_directory":"%s"}\n' "$CONFIGURED_TARGET";;
clean) [ "$2" = --target-dir ] && [ ! -e "$3" ] || exit 98; printf '%s\n' "$3";;
*) exit 99;;
esac
"#,
    );
    let configured = f.root.join("configured target");
    let isolated = f.root.join(".products/project");
    for (args, dir) in [
        (vec![], &configured),
        (vec!["-i"], &isolated),
        (vec![], &isolated), // automatically reuse existing isolated directory
        (vec!["--target", "custom"], &f.project.join("custom")),
    ] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("artifact"), "build").unwrap();
        let r = report(f.run(&args), true);
        let stage = &r.stages[0];
        assert_eq!(
            stage.command.as_ref().unwrap().args,
            ["clean", "--target-dir", dir.to_str().unwrap()]
        );
        assert!(!dir.exists());
        assert!(f.project.join("target/keep").is_file());
        assert!(f.project.join("Cargo.toml").is_file());
    }
}

#[test]
fn cmake_and_meson_clean_configured_directories_and_skip_unconfigured_commands() {
    for (marker, system, configured_marker, expected) in [
        (
            "CMakeLists.txt",
            "cmake",
            "build/CMakeCache.txt",
            vec!["--build", "{target}", "--target", "clean"],
        ),
        (
            "meson.build",
            "meson",
            "build/meson-private/coredata.dat",
            vec!["compile", "-C", "{target}", "--clean"],
        ),
    ] {
        let f = Fixture::new();
        f.file(marker);
        f.file(configured_marker);
        f.tool(
            system,
            &format!("test -f '{configured_marker}' || exit 97; printf '%s\n' \"$@\""),
        );
        let target = f.project.join("build");
        let r = report(f.run(&[]), true);
        let expected: Vec<_> = expected
            .into_iter()
            .map(|arg| {
                if arg == "{target}" {
                    target.to_str().unwrap()
                } else {
                    arg
                }
            })
            .collect();
        assert_eq!(r.stages[0].command.as_ref().unwrap().args, expected);
        assert!(!target.exists());
        f.file("build/partial");
        assert!(report(f.run(&[]), true).stages[0].command.is_none());
        assert!(!target.exists());
        assert!(report(f.run(&[]), true).stages[0].command.is_none());
    }
}

#[test]
fn other_backends_clean_without_removing_bitbake_configuration_or_conan_cache() {
    for (marker, tool, output, verb) in [
        ("Makefile", "make", "build", "clean"),
        ("Justfile", "just", "target", "clean"),
        ("pom.xml", "mvn", "target", "clean"),
        ("lakefile.lean", "lake", ".lake/build", "clean"),
        ("conanfile.py", "conan", "build", ""),
    ] {
        let f = Fixture::new();
        f.file(marker);
        f.file(&format!("{output}/artifact"));
        f.tool(
            tool,
            &format!("test ! -e '{output}' || exit 97; printf '%s\n' \"$@\""),
        );
        let r = report(f.run(&[]), true);
        if verb.is_empty() {
            assert!(r.stages[0].command.is_none());
        } else {
            assert_eq!(r.stages[0].command.as_ref().unwrap().args, [verb]);
        }
        assert!(!f.project.join(output).exists());
        assert!(f.project.join(marker).exists());
    }
    let f = Fixture::new();
    f.file("conf/local.conf");
    f.file("conf/bblayers.conf");
    f.tool("bitbake", "printf '%s\n' \"$@\"");
    let r = report(f.run(&["--recipe", "demo"]), true);
    assert_eq!(
        r.stages[0].command.as_ref().unwrap().args,
        ["-c", "clean", "demo"]
    );
    assert!(f.project.join("conf/local.conf").is_file());
}

#[test]
fn failure_and_unsafe_targets_do_not_delete_output() {
    let f = Fixture::new();
    f.file("meson.build");
    f.file("src/main.c");
    f.file("build/meson-private/coredata.dat");
    f.tool("meson", "exit 17");
    let r = report(f.run(&[]), false);
    assert_eq!(r.stages[0].status, StageStatus::Failed);
    assert_eq!(r.stages[0].exit_code, Some(17));
    assert!(f.project.join("build").exists());

    let outside = f.root.join("other");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "sentinel").unwrap();
    symlink(&outside, f.project.join("link")).unwrap();
    f.file("go-module/go.mod");
    f.file("go-module/main.go");
    f.file("go-workspace/go.work");
    f.file("go-workspace/keep");
    for target in [
        Path::new("."),
        Path::new(".."),
        Path::new("src"),
        Path::new("link"),
        Path::new("link/subdir"),
        Path::new("go-module"),
        Path::new("go-workspace"),
        &f.root,
    ] {
        let output = f.run(&["--target", target.to_str().unwrap()]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }
    assert!(outside.join("keep").is_file());
    assert!(f.project.join("src/main.c").is_file());
    assert!(f.project.join("go-module/main.go").is_file());
    assert!(f.project.join("go-workspace/keep").is_file());
    assert!(f.project.join("meson.build").exists());
    assert_eq!(f.run(&["--install"]).status.code(), Some(2));
    assert_eq!(f.run(&["--recursive"]).status.code(), Some(2));
}

#[test]
fn clean_runs_in_selected_pixi_environment() {
    let f = Fixture::new();
    f.file("Cargo.toml");
    f.file("pixi.toml");
    let target = f.root.join("configured target");
    fs::create_dir(&target).unwrap();
    f.tool(
        "cargo",
        r#"case "$1" in
metadata) printf '{"target_directory":"%s"}\n' "$CONFIGURED_TARGET";;
clean) [ "$2" = --target-dir ] && [ "$3" = "$CONFIGURED_TARGET" ];;
*) exit 99;;
esac"#,
    );
    f.tool(
        "pixi",
        r#"printf '%s\n' "$@" >> "$HOME/pixi-calls"
[ "$1" = run ] && [ "$2" = --manifest-path ] && [ "$4" = --executable ] && [ "$5" = -- ] || exit 99
shift 5
exec "$@""#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&f.project)
        .env("HOME", &f.root)
        .env("PATH", f.root.join("bin"))
        .env("PIXI_BIN", f.root.join("bin/pixi"))
        .env("CONFIGURED_TARGET", &target)
        .args(["--clean", "--json", "--environment", "pixi"])
        .output()
        .unwrap();
    let result = report(output, true);
    assert_eq!(
        result.stages[0].command.as_ref().unwrap().program,
        f.root.join("bin/pixi").to_str().unwrap()
    );
    let calls = fs::read_to_string(f.root.join("pixi-calls")).unwrap();
    assert!(calls.contains("cargo\nmetadata\n"));
    assert!(calls.contains("cargo\nclean\n"));
    assert!(!target.exists());
}

#[test]
fn independent_clean_removes_output_even_if_backend_clean_fails() {
    let f = Fixture::new();
    f.file("Makefile");
    f.file("build/artifact");
    f.tool("make", "test ! -d build || exit 98; exit 17");
    let r = report(f.run(&[]), false);
    assert_eq!(r.stages[0].exit_code, Some(17));
    assert!(!f.project.join("build").exists());
    assert!(f.project.join("Makefile").exists());
}

#[test]
fn refuses_clean_of_git_tracked_output_directory() {
    let f = Fixture::new();
    f.file("Cargo.toml");
    f.file("custom/tracked.txt");
    let output = Command::new("git")
        .current_dir(&f.project)
        .args(["init", "-q"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = Command::new("git")
        .current_dir(&f.project)
        .args(["add", "custom/tracked.txt"])
        .output()
        .unwrap();
    assert!(output.status.success());
    f.tool("cargo", "exit 98");
    let output = f.run(&["--target", "custom"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["error"].as_str().unwrap().contains("Git-tracked files"));
    assert!(f.project.join("custom/tracked.txt").is_file());
}

#[test]
fn cargo_clean_accepts_configured_parent_path_without_following_symlinks() {
    let f = Fixture::new();
    f.file("Cargo.toml");
    f.file("src/keep");
    let target = f.root.join("shared-target");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("artifact"), "build").unwrap();
    f.tool(
        "cargo",
        r#"case "$1" in
metadata) printf '{"target_directory":"%s/../shared-target"}\n' "$PWD";;
clean) [ "$2" = --target-dir ] && [ "$3" = "$HOME/shared-target" ] && [ ! -e "$3" ];;
*) exit 99;;
esac"#,
    );
    report(f.run(&[]), true);
    assert!(!target.exists());
    assert!(f.project.join("src/keep").exists());
    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep"), "do not remove").unwrap();
    symlink(&target, f.project.join("link")).unwrap();
    for path in ["link/../shared-target", "missing/../src", "../project/src"] {
        assert_eq!(f.run(&["--target", path]).status.code(), Some(2), "{path}");
    }
    assert!(target.join("keep").exists());
    assert!(f.project.join("src/keep").exists());
}

#[test]
fn clean_observer_receives_live_events_without_changing_captured_report() {
    use build_wrapper::{BuildSystem, ExecutionEnvironment, clean::{CleanProgress, clean_with_observer}};
    use build_wrapper::process::OutputMode;
    let f = Fixture::new();
    // Conan without a configured Meson directory needs only guarded removal.
    f.file("conanfile.py");
    let target = f.project.join("build");
    f.file("build/artifact");
    let mut messages = Vec::new();
    let mut observe = |event: CleanProgress<'_>| match event {
        CleanProgress::Running => messages.push("running".to_string()),
        CleanProgress::Removed(path) => messages.push(path.display().to_string()),
    };
    let report = clean_with_observer(
        BuildSystem::Conan, &f.project, &target, &[], &ExecutionEnvironment::Native,
        OutputMode::Live, &mut observe,
    ).unwrap();
    assert!(report.succeeded());
    assert!(!target.exists());
    assert_eq!(messages, vec!["running".to_string(), target.display().to_string()]);
    f.file("build/artifact");
    let report = clean_with_observer(
        BuildSystem::Conan, &f.project, &target, &[], &ExecutionEnvironment::Native,
        OutputMode::Capture, |_| panic!("capture must not emit live progress"),
    ).unwrap();
    assert!(report.succeeded());
    assert_eq!(report.stderr, format!("Cleaned output directory: {}\n", target.display()));
    assert!(!target.exists());
}
