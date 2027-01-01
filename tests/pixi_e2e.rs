// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

use build_wrapper::{BuildCommands, CommandSpec, EnvironmentMode, ExecutionEnvironment};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn configured_pixi() -> String {
    std::env::var("PIXI_BIN").unwrap_or_else(|_| {
        Path::new(&std::env::var("HOME").unwrap())
            .join(".pixi/bin/pixi")
            .to_string_lossy()
            .into_owned()
    })
}

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("build-wrapper-pixi-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn detects_nearest_manifest_without_confusing_plain_pyproject() {
    let project = Project::new();
    let component = project.0.join("component");
    fs::create_dir(&component).unwrap();
    fs::write(
        component.join("pyproject.toml"),
        "[project]\nname = 'component'",
    )
    .unwrap();
    assert_eq!(
        ExecutionEnvironment::resolve(&component, EnvironmentMode::Auto, None).unwrap(),
        ExecutionEnvironment::Native
    );
    assert!(ExecutionEnvironment::resolve(&component, EnvironmentMode::Pixi, None).is_err());
    let root_manifest = project.0.join("pixi.toml");
    fs::write(&root_manifest, "").unwrap();
    assert_eq!(
        ExecutionEnvironment::resolve(&component, EnvironmentMode::Auto, None).unwrap(),
        ExecutionEnvironment::Pixi {
            manifest: root_manifest,
            name: None
        }
    );
    let local_manifest = component.join("pyproject.toml");
    fs::write(&local_manifest, "[tool.pixi.workspace]\nchannels = []").unwrap();
    assert_eq!(
        ExecutionEnvironment::resolve(&component, EnvironmentMode::Auto, Some("dev")).unwrap(),
        ExecutionEnvironment::Pixi {
            manifest: local_manifest,
            name: Some("dev".into())
        }
    );
    assert_eq!(
        ExecutionEnvironment::resolve(&component, EnvironmentMode::Native, None).unwrap(),
        ExecutionEnvironment::Native
    );
    assert!(
        ExecutionEnvironment::resolve(&component, EnvironmentMode::Native, Some("dev")).is_err()
    );
}

#[test]
fn wraps_all_stages_without_changing_arguments_or_environment() {
    let original = CommandSpec {
        when_autoreconf_needed: Some("bootstrap".into()),
        when_make_target: Some("check".into()),
        when_meson_target: Some(build_wrapper::MesonTarget {
            introspection: "build/meson-info/intro-targets.json".into(),
            name: "lint".into(),
        }),
        when_meson_tests: Some("build/meson-info/intro-tests.json".into()),
        ..CommandSpec::new("program")
            .args(["arg with spaces", "-v", "$HOME", "; echo no", ""])
            .env("EXAMPLE", "some value")
            .cwd("component")
    };
    let commands = BuildCommands {
        setup: Some(original.clone()),
        build: Some(original.clone()),
        lint: Some(original.clone()),
        test: Some(original.clone()),
    };
    let env = ExecutionEnvironment::Pixi {
        manifest: PathBuf::from("/project with spaces/pixi.toml"),
        name: Some("dev".into()),
    };
    let wrapped = env.wrap(commands.clone()).unwrap();
    for cmd in [wrapped.setup, wrapped.build, wrapped.lint, wrapped.test] {
        let cmd = cmd.unwrap();
        assert_eq!(cmd.program, configured_pixi());
        assert_eq!(
            cmd.args,
            [
                "run",
                "--manifest-path",
                "/project with spaces/pixi.toml",
                "--executable",
                "--environment",
                "dev",
                "--",
                "program",
                "arg with spaces",
                "-v",
                "$HOME",
                "; echo no",
                ""
            ]
        );
        assert_eq!(cmd.env, original.env);
        assert_eq!(cmd.cwd, original.cwd);
        assert_eq!(cmd.when_autoreconf_needed, original.when_autoreconf_needed);
        assert_eq!(cmd.when_make_target, original.when_make_target);
        assert_eq!(cmd.when_meson_target, original.when_meson_target);
        assert_eq!(cmd.when_meson_tests, original.when_meson_tests);
    }
    assert_eq!(
        ExecutionEnvironment::Native.wrap(commands).unwrap().build,
        Some(original)
    );
    assert!(env.wrap(BuildCommands::default()).unwrap().setup.is_none());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Output};

    fn executable(path: &Path, contents: &str) {
        fs::write(path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn invoke(dir: &Path, bin: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(dir)
            .env("PATH", bin)
            .env("PIXI_BIN", bin.join("pixi"))
            .args(args)
            .output()
            .unwrap()
    }

    fn setup() -> (Project, PathBuf, PathBuf) {
        let project = Project::new();
        let bin = project.0.join("bin");
        let component = project.0.join("component");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&component).unwrap();
        fs::write(project.0.join("pixi.toml"), "").unwrap();
        fs::write(component.join("meson.build"), "").unwrap();
        // The fake Meson does not configure a real project.
        let info = component.join("build/meson-info");
        fs::create_dir_all(&info).unwrap();
        fs::write(info.join("intro-targets.json"), "[]").unwrap();
        fs::write(info.join("intro-tests.json"), r#"[{"name":"example"}]"#).unwrap();
        executable(
            &bin.join("pixi"),
            "#!/bin/sh\n[ \"$1\" = run ] && [ \"$2\" = --manifest-path ] && [ -f \"$3\" ] && [ \"$4\" = --executable ] || exit 98\nshift 4\nif [ \"$1\" = --environment ]; then [ \"$2\" = dev ] || exit 97; shift 2; fi\n[ \"$1\" = -- ] || exit 96\nshift\nexport PIXI_TEST=active\nexec \"$@\"\n",
        );
        executable(
            &bin.join("meson"),
            "#!/bin/sh\nprintf '%s\\n' \"$PIXI_TEST\" \"$PWD\" \"$@\"\n",
        );
        (project, bin, component)
    }

    #[test]
    fn cli_wraps_meson_setup_build_test_and_configure_only() {
        let (_project, bin, component) = setup();
        let output = invoke(&component, &bin, &["--pixi-env", "dev", "--json"]);
        assert!(output.status.success(), "{:?}", output);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        for (index, action) in [(0, "setup"), (1, "compile"), (3, "test")] {
            let stage = &report["stages"][index];
            assert_eq!(stage["status"], "succeeded");
            assert_eq!(
                stage["command"]["program"],
                bin.join("pixi").to_str().unwrap()
            );
            let stdout = stage["stdout"].as_str().unwrap();
            assert!(stdout.starts_with(&format!("active\n{}\n{action}\n", component.display())));
        }
        assert_eq!(report["stages"][2]["status"], "skipped");
        assert!(
            report["stages"][3]["stdout"]
                .as_str()
                .unwrap()
                .contains("--no-rebuild\n")
        );
        let info = component.join("build/meson-info/intro-targets.json");
        fs::write(&info, r#"[{"name":"lint"}]"#).unwrap();
        let output = invoke(&component, &bin, &["--pixi-env", "dev", "--json"]);
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let lint = &report["stages"][2];
        assert_eq!(lint["status"], "succeeded");
        assert_eq!(
            lint["command"]["program"],
            bin.join("pixi").to_str().unwrap()
        );
        assert!(lint["stdout"].as_str().unwrap().ends_with("lint\n"));
        fs::write(&info, "invalid json").unwrap();
        let output = invoke(&component, &bin, &["--json"]);
        assert_eq!(output.status.code(), Some(1));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["stages"][2]["status"], "failed");
        assert_eq!(report["stages"][3]["status"], "not_run");
        fs::write(&info, "[]").unwrap();
        let output = invoke(
            &component,
            &bin,
            &["--configure", "--", "--buildtype=debug"],
        );
        assert!(output.status.success(), "{:?}", output);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.starts_with("active\n"));
        assert!(stdout.contains("--buildtype=debug\n"));
        let output = invoke(&component, &bin, &["--environment", "native", "--json"]);
        assert!(output.status.success(), "{:?}", output);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["stages"][0]["command"]["program"], "meson");
    }

    #[test]
    fn recursive_inherits_pixi_but_excludes_installed_environment() {
        let (project, bin, component) = setup();
        let ignored = project.0.join(".pixi/envs/default");
        fs::create_dir_all(&ignored).unwrap();
        fs::write(ignored.join("Makefile"), "all:").unwrap();
        let output = invoke(&project.0, &bin, &["--recursive", "--json"]);
        assert!(output.status.success(), "{:?}", output);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["total"], 1);
        assert_eq!(
            report["projects"][0]["project"],
            component.to_str().unwrap()
        );
        assert_eq!(
            report["projects"][0]["report"]["stages"][0]["command"]["program"],
            bin.join("pixi").to_str().unwrap()
        );
    }

    #[test]
    fn native_opt_out_preserves_stale_prefix_and_explicit_manifest_repairs_it() {
        let (project, bin, component) = setup();
        let prefix = project.0.join(".pixi/envs/dev");
        fs::create_dir_all(prefix.join("conda-meta")).unwrap();
        fs::write(
            prefix.join("conda-meta/pixi_env_prefix"),
            project.0.join("old/.pixi/envs/dev/conda-meta").to_str().unwrap(),
        ).unwrap();
        fs::write(prefix.join("stale"), "old package").unwrap();
        let native = invoke(&component, &bin, &["--environment", "native", "--json"]);
        assert!(native.status.success(), "{native:?}");
        assert!(prefix.join("stale").exists());
        let manifest = project.0.join("pixi.toml");
        let output = invoke(
            &component,
            &bin,
            &["--pixi-manifest", manifest.to_str().unwrap(), "--pixi-env", "dev", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        assert!(!prefix.exists());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(report["debug"].as_str().unwrap().contains("Removed relocated environment"));
        assert_eq!(report["stages"][0]["command"]["args"][2], manifest.to_str().unwrap());
    }

    #[test]
    fn missing_pixi_reports_command_and_directory_and_stops() {
        let (_project, bin, component) = setup();
        fs::remove_file(bin.join("pixi")).unwrap();
        let output = invoke(&component, &bin, &[]);
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("process error:"));
        assert!(stderr.contains(&format!(
            "command: {:?}",
            bin.join("pixi").to_str().unwrap()
        )));
        assert!(stderr.contains(component.to_str().unwrap()));
        assert!(output.stdout.is_empty());
        assert!(stderr.contains("Build system: Meson, Environment: Pixi ("));
        assert!(stderr.contains("Setup: Failed"));
        assert!(stderr.contains("Build: NotRun"));
    }

    #[test]
    fn cli_defaults_to_home_pixi_and_honors_explicit_override() {
        let (project, bin, component) = setup();
        let home = project.0.join("home with spaces");
        let default = home.join(".pixi/bin/pixi");
        fs::create_dir_all(default.parent().unwrap()).unwrap();
        fs::copy(bin.join("pixi"), &default).unwrap();

        let run = |override_bin: Option<&Path>| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
            command
                .current_dir(&component)
                .env("PATH", &bin)
                .env("HOME", &home)
                .env_remove("PIXI_BIN")
                .arg("--json");
            if let Some(program) = override_bin {
                command.env("PIXI_BIN", program);
            }
            command.output().unwrap()
        };
        let output = run(None);
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["stages"][0]["command"]["program"],
            default.to_str().unwrap()
        );

        let explicit = bin.join("pixi");
        let output = run(Some(&explicit));
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["stages"][0]["command"]["program"],
            explicit.to_str().unwrap()
        );

        let missing = bin.join("not-installed");
        let output = run(Some(&missing));
        assert_eq!(output.status.code(), Some(1));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["stages"][0]["command"]["program"],
            missing.to_str().unwrap()
        );
        assert_eq!(report["stages"][0]["status"], "failed");

        fs::remove_file(&default).unwrap();
        let output = run(None);
        assert_eq!(output.status.code(), Some(1));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["stages"][0]["command"]["program"],
            default.to_str().unwrap()
        );
    }

    #[test]
    fn real_pixi_recovers_a_moved_workspace_noninteractively() {
        let pixi = configured_pixi();
        if !Command::new(&pixi)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!("SKIP real Pixi: pixi not installed");
            return;
        }
        let project = Project::new();
        let old = project.0.join("old workspace");
        let new = project.0.join("new workspace");
        let meta = old.join(".pixi/envs/default/conda-meta");
        fs::create_dir_all(&meta).unwrap();
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-64",
            ("linux", "aarch64") => "linux-aarch64",
            ("macos", "x86_64") => "osx-64",
            ("macos", "aarch64") => "osx-arm64",
            _ => return,
        };
        fs::write(old.join("pixi.toml"), format!(
            "[workspace]\nname = 'moved-test'\nchannels = []\nplatforms = ['{platform}']\n"
        )).unwrap();
        // Empty workspaces require no downloads and do not write this file
        // themselves. Reproduce the actual Pixi installed-prefix metadata.
        fs::write(meta.join("pixi_env_prefix"), meta.to_str().unwrap()).unwrap();
        fs::write(meta.join("stale-package"), "old installation").unwrap();
        fs::write(old.join("commands.json"), r#"{"build":{"program":"printf","args":["recovered\n"]}}"#).unwrap();
        fs::rename(&old, &new).unwrap();

        let direct = Command::new(&pixi)
            .current_dir(&new)
            .arg("run")
            .arg("--manifest-path")
            .arg(new.join("pixi.toml"))
            .args(["--executable", "--", "printf", "recovered\n"])
            .output()
            .unwrap();
        assert!(!direct.status.success(), "{direct:?}");
        assert!(
            String::from_utf8_lossy(&direct.stderr).contains("environment directory has moved"),
            "{direct:?}"
        );

        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&new)
            .env("PIXI_BIN", &pixi)
            .args(["--commands", "commands.json", "--json"])
            .output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["stages"][1]["stdout"], "recovered\n");
        assert!(report["debug"].as_str().unwrap().contains("Removed relocated environment"));
        assert!(!new.join(".pixi/envs/default/conda-meta/stale-package").exists());
        assert!(new.join("pixi.toml").is_file());
    }

    #[test]
    fn real_pixi_preserves_cwd_literal_arguments_and_avoids_task_collision() {
        if !Command::new(configured_pixi())
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!("SKIP real Pixi: pixi not installed");
            return;
        }
        let project = Project::new();
        let component = project.0.join("component");
        fs::create_dir(&component).unwrap();
        // Empty workspace: no dependency downloads are required.
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => "linux-64",
            ("linux", "aarch64") => "linux-aarch64",
            ("macos", "x86_64") => "osx-64",
            ("macos", "aarch64") => "osx-arm64",
            _ => return,
        };
        fs::write(project.0.join("pixi.toml"), format!("[workspace]\nname = 'test'\nchannels = []\nplatforms = ['{platform}']\n[tasks]\nprintf = 'false'\n")).unwrap();
        let env = ExecutionEnvironment::resolve(&component, EnvironmentMode::Auto, None).unwrap();
        let commands = env
            .wrap(BuildCommands {
                build: Some(CommandSpec::new("printf").args([
                    "%s\\n",
                    "a b",
                    "$HOME",
                    "; touch unwanted",
                    "",
                ])),
                test: Some(CommandSpec::new("pwd")),
                ..Default::default()
            })
            .unwrap();
        let report = build_wrapper::BltRunner::new(&component, commands)
            .run()
            .unwrap();
        assert!(report.succeeded(), "{report:#?}");
        assert_eq!(report.stages[1].stdout, "a b\n$HOME\n; touch unwanted\n\n");
        assert_eq!(report.stages[3].stdout.trim(), component.to_str().unwrap());
        assert!(!component.join("unwanted").exists());
    }
}
