// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{BuildCommands, CommandSpec};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Project(PathBuf);
impl Project {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("build-wrapper-live-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn shell(script: &str) -> CommandSpec {
    CommandSpec::new("sh").args(["-c", script])
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

const OUT: &[u8] = b"out\xff\r";
const ERR: &[u8] = b"err\xfe\r";
// No newline: this catches line buffering and lossy string conversion.
const WAITING: &str = r"printf 'out\377\r'; printf 'err\376\r' >&2;
while [ ! -f release ]; do sleep 0.02; done; printf done";

fn write_commands(dir: &Path, commands: BuildCommands) -> PathBuf {
    let path = dir.join("commands.json");
    fs::write(&path, serde_json::to_vec(&commands).unwrap()).unwrap();
    path
}

fn verify_live(mut command: Command, project: &Path) -> (Vec<u8>, Vec<u8>) {
    let stdout = project.join("stdout");
    let stderr = project.join("stderr");
    let mut child = command
        .current_dir(project)
        .stdout(Stdio::from(File::create(&stdout).unwrap()))
        .stderr(Stdio::from(File::create(&stderr).unwrap()))
        .spawn()
        .unwrap();

    // The command cannot finish until the test observes its actual bytes.
    // Always release it after the timeout, even on a regression.
    let deadline = Instant::now() + Duration::from_secs(5);
    let observed = loop {
        if contains(&fs::read(&stdout).unwrap(), OUT) && contains(&fs::read(&stderr).unwrap(), ERR)
        {
            break child.try_wait().unwrap().is_none();
        }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            break false;
        }
        thread::sleep(Duration::from_millis(10));
    };
    fs::write(project.join("release"), "").unwrap();
    let status = child.wait().unwrap();
    let out = fs::read(stdout).unwrap();
    let err = fs::read(stderr).unwrap();
    assert!(
        observed,
        "output was not visible before exit: {out:?}, {err:?}"
    );
    assert!(status.success(), "{err:?}");
    (out, err)
}

fn cli(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
    command
        .args(["--environment", "native", "--commands"])
        .arg(config);
    command
}

#[test]
fn normal_pipeline_inherits_streams_without_replay() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            setup: Some(shell("printf setup")),
            build: Some(shell(WAITING)),
            lint: Some(shell("printf lint")),
            test: Some(shell("printf test")),
        },
    );
    let (out, err) = verify_live(cli(&config), &project.0);
    assert_eq!(out, b"setupout\xff\rdonelinttest");
    assert_eq!(
        err.windows(ERR.len())
            .filter(|window| *window == ERR)
            .count(),
        1
    );
    for marker in [
        "Setup: Succeeded",
        "Build: Running",
        "Build: Succeeded",
        "Lint: Succeeded",
        "Test: Succeeded",
    ] {
        assert!(contains(&err, marker.as_bytes()), "{err:?}");
    }
}

#[test]
fn configure_only_inherits_streams_without_wrapper_output() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            setup: Some(shell(WAITING)),
            build: Some(shell("exit 99")),
            ..Default::default()
        },
    );
    let mut command = cli(&config);
    command.arg("--configure");
    let (out, err) = verify_live(command, &project.0);
    assert_eq!(out, b"out\xff\rdone");
    assert_eq!(err, ERR);
}

#[test]
fn recursive_cli_inherits_streams_and_reports_status_separately() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new();
    fs::write(project.0.join("Makefile"), "").unwrap();
    // A fake make avoids relying on external build tools.
    let bin = project.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let make = bin.join("make");
    fs::write(&make, format!("#!/bin/sh\n{WAITING}\n")).unwrap();
    fs::set_permissions(&make, fs::Permissions::from_mode(0o755)).unwrap();
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
    command
        .args(["--environment", "native", "--recursive"])
        .env("PATH", std::env::join_paths(paths).unwrap());
    let (out, err) = verify_live(command, &project.0);
    assert_eq!(out, b"out\xff\rdone");
    assert!(contains(&err, ERR));
    assert!(contains(&err, b"1 succeeded, 0 failed"));
}

#[test]
fn failed_live_stage_does_not_run_later_stages() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            build: Some(shell("printf build; printf diagnostic >&2; exit 17")),
            lint: Some(shell("printf forbidden")),
            test: Some(shell("printf forbidden")),
            ..Default::default()
        },
    );
    let output = cli(&config).current_dir(&project.0).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"build");
    assert!(contains(&output.stderr, b"diagnostic"));
    assert!(contains(&output.stderr, b"Build: Failed"));
    assert!(contains(&output.stderr, b"Lint: NotRun"));
    assert!(contains(&output.stderr, b"Test: NotRun"));
}

#[test]
fn json_mode_captures_both_streams_without_leaking_output() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            build: Some(shell("printf stdout; printf stderr >&2")),
            ..Default::default()
        },
    );
    let output = cli(&config)
        .current_dir(&project.0)
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let report: build_wrapper::RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.stages[1].stdout, "stdout");
    assert_eq!(report.stages[1].stderr, "stderr");
}

#[test]
fn real_pixi_passes_live_streams_if_installed() {
    let pixi = std::env::var("PIXI_BIN").unwrap_or_else(|_| {
        Path::new(&std::env::var("HOME").unwrap_or_default())
            .join(".pixi/bin/pixi")
            .to_string_lossy()
            .into_owned()
    });
    if !Command::new(&pixi)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        eprintln!("SKIP real Pixi: pixi not installed");
        return;
    }
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-64",
        ("linux", "aarch64") => "linux-aarch64",
        ("macos", "x86_64") => "osx-64",
        ("macos", "aarch64") => "osx-arm64",
        _ => return,
    };
    let project = Project::new();
    fs::write(
        project.0.join("pixi.toml"),
        format!("[workspace]\nname = 'live-output'\nchannels = []\nplatforms = ['{platform}']\n"),
    )
    .unwrap();
    let config = write_commands(
        &project.0,
        BuildCommands {
            build: Some(shell(WAITING)),
            ..Default::default()
        },
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
    command
        .args(["--environment", "pixi", "--commands"])
        .arg(config)
        .env("PIXI_BIN", pixi);
    let (out, err) = verify_live(command, &project.0);
    assert_eq!(out, b"out\xff\rdone");
    assert!(contains(&err, ERR));
    assert!(contains(&err, b"Build: Succeeded"));
}

#[test]
fn erroronly_discards_stdout_but_preserves_stderr_and_failure() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            build: Some(shell("printf hidden; printf diagnostic >&2; exit 17")),
            test: Some(shell("touch unexpected-test")),
            ..Default::default()
        },
    );
    for json in [false, true] {
        let mut command = cli(&config);
        command.current_dir(&project.0).arg("--erroronly");
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!project.0.join("unexpected-test").exists());
        if json {
            let report: build_wrapper::RunReport = serde_json::from_slice(&output.stdout).unwrap();
            let build = &report.stages[1];
            assert_eq!(build.exit_code, Some(17));
            assert_eq!(build.stderr, "diagnostic");
            assert!(build.stdout.is_empty());
            assert!(output.stderr.is_empty());
        } else {
            assert!(output.stdout.is_empty());
            assert!(contains(&output.stderr, b"diagnostic"));
            assert!(contains(&output.stderr, b"Build: Failed"));
        }
    }
}

#[test]
fn erroronly_supports_configure_only_and_recursive_built_in_profiles() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            setup: Some(shell("printf hidden; printf configure-diagnostic >&2")),
            ..Default::default()
        },
    );
    for json in [false, true] {
        let mut command = cli(&config);
        command
            .current_dir(&project.0)
            .args(["--configure", "--erroronly"]);
        if json {
            command.arg("--json");
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        if json {
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["stdout"], "");
            assert_eq!(report["stderr"], "configure-diagnostic");
        } else {
            assert!(output.stdout.is_empty());
            assert!(contains(&output.stderr, b"configure-diagnostic"));
        }
    }
    fs::write(
        project.0.join("Makefile"),
        "all:\n\t@printf hidden; printf recursive-diagnostic >&2\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
        .current_dir(&project.0)
        .args([
            "--recursive",
            "--force",
            "--erroronly",
            "--environment",
            "native",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(contains(&output.stderr, b"recursive-diagnostic"));
}

#[test]
fn erroronly_keeps_internal_profile_query_stdout_for_decisions() {
    use build_wrapper::{BltRunner, Stage, StageStatus, process::OutputMode};
    let project = Project::new();
    let mut runner = BltRunner::new(
        &project.0,
        BuildCommands {
            build: Some(shell("printf hidden; printf build-diagnostic >&2")),
            ..Default::default()
        },
    );
    runner.profile_check = Some(shell(
        "printf '[\"default\"]'; printf profile-diagnostic >&2",
    ));
    runner.profile_detect = Some(shell("exit 99"));
    let report = runner
        .run_with_output_mode(OutputMode::CaptureErrors, |_| {}, |_| {})
        .unwrap();
    assert!(report.succeeded());
    let profile = report
        .stages
        .iter()
        .find(|s| s.stage == Stage::ProfileCheck)
        .unwrap();
    assert!(profile.stdout.is_empty());
    assert_eq!(profile.stderr, "profile-diagnostic");
    assert_eq!(report.stages[1].status, StageStatus::Skipped);
    assert!(report.stages.iter().all(|s| s.stdout.is_empty()));
}

#[test]
fn erroronly_filters_version_control_and_clean_commands() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new();
    fs::create_dir(project.0.join(".svn")).unwrap();
    fs::create_dir(project.0.join("bin")).unwrap();
    let tool = project.0.join("bin/svn");
    fs::write(
        &tool,
        "#!/bin/sh\nprintf hidden; printf update-diagnostic >&2\n",
    )
    .unwrap();
    fs::set_permissions(tool, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(project.0.join("Makefile"), "all:\n\t@mkdir -p build; touch build/artifact; printf hidden; printf build-diagnostic >&2\nclean:\n\t@printf hidden; printf clean-diagnostic >&2\n").unwrap();
    let path = std::env::join_paths(std::iter::once(project.0.join("bin")).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    for (args, stage, diagnostic) in [
        (
            vec!["--update", "--force"],
            build_wrapper::Stage::Update,
            "update-diagnostic",
        ),
        (
            vec!["--clean"],
            build_wrapper::Stage::Clean,
            "clean-diagnostic",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&project.0)
            .env("PATH", &path)
            .args(["--environment", "native", "--erroronly", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let report: build_wrapper::RunReport = serde_json::from_slice(&output.stdout).unwrap();
        assert!(report.stages.iter().all(|s| s.stdout.is_empty()));
        assert!(
            report
                .stages
                .iter()
                .find(|s| s.stage == stage)
                .unwrap()
                .stderr
                .contains(diagnostic)
        );
    }
}

#[test]
fn progress_timestamps_are_monotonic_and_include_elapsed_stage_time() {
    let project = Project::new();
    let config = write_commands(
        &project.0,
        BuildCommands {
            build: Some(shell("sleep 0.15; printf native-output")),
            ..Default::default()
        },
    );
    let output = cli(&config).current_dir(&project.0).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"native-output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut previous = 0;
    let mut build_started = None;
    let mut build_finished = None;
    for line in stderr
        .lines()
        .filter_map(|line| line.strip_prefix("## [BLT] "))
    {
        let (timestamp, message) = line.split_once(' ').unwrap();
        let (seconds, millis) = timestamp.split_once('.').unwrap();
        assert!(seconds.len() >= 3 && millis.len() == 1, "{timestamp}");
        assert!(seconds.bytes().all(|b| b.is_ascii_digit()));
        assert!(millis.bytes().all(|b| b.is_ascii_digit()));
        let time = seconds.parse::<u64>().unwrap() * 1000 + millis.parse::<u64>().unwrap() * 100;
        assert!(time >= previous, "{stderr}");
        previous = time;
        match message {
            "Build: Running" => build_started = Some(time),
            "Build: Succeeded" => build_finished = Some(time),
            _ => {}
        }
    }
    assert!(
        build_finished.unwrap() - build_started.unwrap() >= 100,
        "{stderr}"
    );
}
