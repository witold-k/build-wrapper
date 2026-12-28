// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::{BuildConfig, BuildSystem, CommandSpec};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "build-wrapper-profiles-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn bitbake(&self) {
        fs::create_dir(self.0.join("conf")).unwrap();
        for file in ["conf/local.conf", "conf/bblayers.conf"] {
            fs::write(self.0.join(file), "").unwrap();
        }
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn backend_dispatch_preserves_detection_priority_and_native_defaults() {
    let project = Project::new();
    project.bitbake();
    let markers = [
        ("Cargo.toml", BuildSystem::Cargo, "target"),
        ("lakefile.toml", BuildSystem::Lake, ".lake/build"),
        ("conanfile.py", BuildSystem::Conan, "build"),
        ("meson.build", BuildSystem::Meson, "build"),
        ("conanfile.txt", BuildSystem::Conan, "build"),
        ("CMakeLists.txt", BuildSystem::Cmake, "build"),
        ("pom.xml", BuildSystem::Maven, "target"),
        ("Justfile", BuildSystem::Just, "target"),
        ("Makefile", BuildSystem::Make, "build"),
    ];
    for (marker, _, _) in markers {
        fs::write(project.0.join(marker), "").unwrap();
    }
    assert_eq!(BuildSystem::detect(&project.0), Some(BuildSystem::Bitbake));
    assert_eq!(
        BuildSystem::Bitbake.default_target_dir(&project.0),
        PathBuf::from(".")
    );
    fs::remove_dir_all(project.0.join("conf")).unwrap();

    for (marker, system, target) in markers {
        assert_eq!(BuildSystem::detect(&project.0), Some(system), "{marker}");
        // Cargo resolves its actual target via cargo metadata; it is covered
        // by the native Cargo target-directory tests, not this marker fixture.
        if system != BuildSystem::Cargo {
            assert_eq!(system.default_target_dir(&project.0), PathBuf::from(target));
        }
        let expected = match system {
            BuildSystem::Cmake => Some(project.0.join("output/CMakeCache.txt")),
            BuildSystem::Meson => Some(project.0.join("output/meson-private/coredata.dat")),
            _ => None,
        };
        assert_eq!(
            system.setup_marker(&project.0, std::path::Path::new("output")),
            expected
        );
        fs::remove_file(project.0.join(marker)).unwrap();
    }
    assert_eq!(BuildSystem::detect(&project.0), None);
}

#[test]
fn conan_profiles_preserve_shared_arguments_and_require_python_for_build() {
    let project = Project::new();
    fs::write(project.0.join("CMakeLists.txt"), "").unwrap();
    fs::write(project.0.join("conanfile.txt"), "").unwrap();
    assert_eq!(BuildSystem::detect(&project.0), Some(BuildSystem::Conan));
    let system = BuildSystem::parse("CONAN").unwrap();
    let mut config = BuildConfig::new(&project.0, "custom output");
    config.setup_args = vec!["-pr:h".into(), "custom profile".into()];
    let commands = system.commands_with_config(&config).unwrap();
    assert!(commands.setup.is_some());
    assert!(commands.build.is_none());
    fs::write(project.0.join("conanfile.py"), "").unwrap();
    let commands = system.commands_with_config(&config).unwrap();
    for (command, verb) in [
        (commands.setup.unwrap(), "install"),
        (commands.build.unwrap(), "build"),
    ] {
        assert_eq!(command.program, "conan");
        assert_eq!(command.args[0], verb);
        assert!(
            command
                .args
                .contains(&project.0.join("custom output").to_str().unwrap().to_owned())
        );
        assert!(command.args.ends_with(&config.setup_args));
    }
    assert!(commands.lint.is_none());
    assert!(commands.test.is_none());
}

#[test]
fn bitbake_requires_configured_directory_and_explicit_targets() {
    let project = Project::new();
    fs::write(project.0.join("example.bb"), "").unwrap();
    assert_eq!(BuildSystem::detect(&project.0), None);
    let system = BuildSystem::parse("bitbake").unwrap();
    let mut config = BuildConfig::new(&project.0, ".");
    assert!(system.commands_with_config(&config).is_err());
    project.bitbake();
    assert_eq!(BuildSystem::detect(&project.0), Some(system));
    assert!(system.commands_with_config(&config).is_err());
    config.build_targets.push("-c".into());
    assert!(system.commands_with_config(&config).is_err());
    config.build_targets = vec!["demo".into(), "demo-image".into()];
    config.test_task = Some("check".into());
    let commands = system.commands_with_config(&config).unwrap();
    assert_eq!(
        commands.build.unwrap(),
        CommandSpec::new("bitbake").args(["demo", "demo-image"])
    );
    assert_eq!(
        commands.test.unwrap(),
        CommandSpec::new("bitbake").args(["-c", "check", "demo", "demo-image"])
    );
    assert!(commands.setup.is_none());
    assert!(commands.lint.is_none());
    config.target_dir = "new-dir".into();
    assert!(system.commands_with_config(&config).is_err());
}

#[cfg(unix)]
mod cli {
    use super::*;
    use build_wrapper::{RunReport, Stage, StageStatus};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Output};

    fn fake_tool(project: &Project, name: &str, body: &str) -> PathBuf {
        let bin = project.0.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let executable = bin.join(name);
        fs::write(&executable, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn run(project: &Project, bin: &std::path::Path, args: &[&str]) -> Output {
        let mut path = vec![bin.to_path_buf()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .arg("--project")
            .arg(&project.0)
            .args(args)
            .arg("--json")
            .env("PATH", std::env::join_paths(path).unwrap())
            .output()
            .unwrap()
    }

    #[test]
    fn bitbake_cli_preserves_arguments_and_failure() {
        let project = Project::new();
        project.bitbake();
        let bin = fake_tool(
            &project,
            "bitbake",
            "printf '%s\\n' \"$@\"; [ \"$1\" != broken ] || { echo 'recipe failed' >&2; exit 17; }",
        );
        let output = run(
            &project,
            &bin,
            &["--recipe", "demo", "--test-task", "check"],
        );
        assert!(output.status.success(), "{:?}", output);
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.stages[1].stdout, "demo\n");
        assert_eq!(report.stages[3].stdout, "-c\ncheck\ndemo\n");
        let output = run(
            &project,
            &bin,
            &["--recipe", "broken", "--test-task", "check"],
        );
        assert_eq!(output.status.code(), Some(1));
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.first_failure().unwrap().stage, Stage::Build);
        assert_eq!(report.stages[1].exit_code, Some(17));
        assert_eq!(report.stages[3].status, StageStatus::NotRun);
        assert_eq!(run(&project, &bin, &[]).status.code(), Some(2));
    }

    #[test]
    fn conan_cli_configure_and_build() {
        let project = Project::new();
        fs::write(project.0.join("conanfile.txt"), "").unwrap();
        let bin = fake_tool(
            &project,
            "conan",
            r#"if [ "$1" = profile ]; then printf '["default"]'; else printf '%s\n' "$@"; fi"#,
        );
        assert_eq!(run(&project, &bin, &[]).status.code(), Some(2));
        let output = run(
            &project,
            &bin,
            &[
                "--configure",
                "--configure-arg",
                "-pr:h",
                "--configure-arg",
                "my profile",
            ],
        );
        assert!(output.status.success(), "{:?}", output);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(report["stdout"].as_str().unwrap().starts_with("install\n"));
        fs::write(project.0.join("conanfile.py"), "").unwrap();
        let output = run(
            &project,
            &bin,
            &["--configure-arg", "-pr:h", "--configure-arg", "my profile"],
        );
        assert!(output.status.success(), "{:?}", output);
        let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.stages[0].stage, Stage::ProfileCheck);
        assert_eq!(report.stages[1].status, StageStatus::Skipped);
        let setup = report
            .stages
            .iter()
            .find(|s| s.stage == Stage::Setup)
            .unwrap();
        let build = report
            .stages
            .iter()
            .find(|s| s.stage == Stage::Build)
            .unwrap();
        assert!(setup.stdout.starts_with("install\n"));
        assert!(build.stdout.starts_with("build\n"));
        assert!(build.stdout.ends_with("-pr:h\nmy profile\n"));
    }

    #[test]
    fn release_install_reconfigures_cmake_and_meson() {
        for system in [BuildSystem::Cmake, BuildSystem::Meson] {
            let project = Project::new();
            let target = project.0.join("build");
            let bin = match system {
                BuildSystem::Cmake => {
                    fs::write(project.0.join("CMakeLists.txt"), "").unwrap();
                    fs::create_dir(&target).unwrap();
                    fs::write(target.join("CMakeCache.txt"), "").unwrap();
                    fake_tool(&project, "ctest", "printf '%s\n' \"$@\"");
                    fake_tool(&project, "cmake", "printf '%s\n' \"$@\"")
                }
                BuildSystem::Meson => {
                    fs::write(project.0.join("meson.build"), "").unwrap();
                    fs::create_dir_all(target.join("meson-private")).unwrap();
                    fs::create_dir_all(target.join("meson-info")).unwrap();
                    fs::write(target.join("meson-private/coredata.dat"), "").unwrap();
                    fs::write(
                        target.join("meson-info/intro-targets.json"),
                        r#"[{"name":"lint"}]"#,
                    )
                    .unwrap();
                    fs::write(
                        target.join("meson-info/intro-tests.json"),
                        r#"[{"name":"example"}]"#,
                    )
                    .unwrap();
                    fake_tool(&project, "meson", "printf '%s\n' \"$@\"")
                }
                _ => unreachable!(),
            };
            let output = run(&project, &bin, &["--install"]);
            assert!(output.status.success(), "{output:?}");
            let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report.stages[0].stage, Stage::Setup);
            assert_eq!(report.stages[0].status, StageStatus::Succeeded);
            let install = report.stages.last().unwrap();
            assert_eq!(install.stage, Stage::Install);
            assert_eq!(install.status, StageStatus::Succeeded);
            match system {
                BuildSystem::Cmake => {
                    assert!(
                        report.stages[0]
                            .stdout
                            .contains("-DCMAKE_BUILD_TYPE=Release")
                    );
                    assert!(report.stages[3].stdout.contains("-C\nRelease\n"));
                    assert!(install.stdout.starts_with("--install\n"));
                }
                BuildSystem::Meson => {
                    assert!(report.stages[0].stdout.contains("--buildtype=release"));
                    assert!(report.stages[0].stdout.contains("--reconfigure"));
                    assert_eq!(report.stages[2].status, StageStatus::Succeeded);
                    assert!(install.stdout.starts_with("install\n"));
                    assert!(install.stdout.contains("--no-rebuild"));
                }
                _ => unreachable!(),
            }
            assert_eq!(
                run(&project, &bin, &["--install", "--no-setup"])
                    .status
                    .code(),
                Some(2)
            );
        }
    }

    #[test]
    fn recursive_discovery_does_not_enter_bitbake_trees() {
        let project = Project::new();
        let nested = project.0.join("yocto-output");
        fs::create_dir_all(nested.join("conf")).unwrap();
        fs::write(nested.join("conf/local.conf"), "").unwrap();
        fs::write(nested.join("conf/bblayers.conf"), "").unwrap();
        fs::write(nested.join("Cargo.toml"), "").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .arg("--recursive")
            .arg(&project.0)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stderr.is_empty(), "{output:?}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["error"].as_str().unwrap().contains("no buildable projects"));
    }
}
