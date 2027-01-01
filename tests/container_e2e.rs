// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(target_os = "linux")]

use build_wrapper::{RunReport, Stage, StageStatus};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Fixture {
    root: PathBuf,
    project: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "build-wrapper-container-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let bin = root.join("bin");
        let project = root.join("workspace/project with spaces");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&project).unwrap();
        let root = root.canonicalize().unwrap();
        let f = Self {
            bin: root.join("bin"),
            project: root.join("workspace/project with spaces"),
            root,
        };
        // A strict fake engine. Every command uses a pinned existing ID,
        // never run/start/stop, and only the expected exec options.
        for engine in ["docker", "podman"] {
            let file = f.bin.join(engine);
            fs::write(&file, r#"#!/usr/bin/env python3
import json, os, subprocess, sys
a = sys.argv[1:]
with open(os.environ["CALLS"], "a") as f:
    f.write(json.dumps(a) + "\n")
ID = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
if a[0] == "create":
    assert a[-3:] == ["--", "localhost/build-image:1", "infinity"], a
    assert "--pull=never" in a, a
    assert a[a.index("--volume")+1] == os.getcwd() + ":" + os.getcwd(), a
    assert a[a.index("--user")+1] == str(os.getuid()) + ":" + str(os.getgid()), a
    assert ("--userns=keep-id" in a) == (os.path.basename(sys.argv[0]) == "podman"), a
    if os.environ.get("FAIL_CREATE") == "1":
        sys.exit(125)
    print(ID)
    sys.exit(0)
if a == ["start", "--", ID]:
    if os.environ.get("FAIL_START") == "1":
        sys.exit(125)
    print(ID)
    sys.exit(0)
if a == ["rm", "--force", "--volumes", "--", ID]:
    if os.environ.get("FAIL_REMOVE") == "1":
        print("simulated remove failure", file=sys.stderr)
        sys.exit(125)
    print(ID)
    sys.exit(0)
if a in (["container", "inspect", "builder"], ["container", "inspect", ID]):
    print(os.environ["INSPECTION"])
    sys.exit(0)
assert a[:3] == ["exec", "--interactive", "--workdir"], a
cwd = a[3]
i = 4
env = os.environ.copy()
while a[i] != "--":
    flag, value = a[i:i+2]
    if flag == "--user":
        assert value == str(os.getuid()) + ":" + str(os.getgid()), a
    elif flag == "--env":
        k, v = value.split("=", 1)
        env[k] = v
    else:
        raise AssertionError(a)
    i += 2
assert a[i+1] == "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
cmd = a[i+2:]
if cmd[0] == "stat":
    p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    fields = p.stdout.strip().split(":")
    if os.environ.get("BAD_IDENTITY") == "1":
        fields[1] = str(int(fields[1]) + 1)
    if os.environ.get("BAD_OWNER") == "1":
        fields[2] = str(int(fields[2]) + 1)
    print(":".join(fields))
    sys.exit(p.returncode)
if cmd[:2] == ["cargo", "metadata"]:
    print(json.dumps({"target_directory": os.environ["CARGO_OUTPUT"]}))
    sys.exit(0)
if cmd[0] == "cargo":
    assert "--message-format=json" in cmd, cmd
    print(json.dumps({"reason":"compiler-message","package_id":"test","manifest_path":cwd+"/Cargo.toml",
        "target":{"name":"test","src_path":cwd+"/src/main.rs"},
        "message":{"level":"error","message":"container compiler failure","code":None,
        "spans":[],"children":[],"rendered":None}}))
    sys.exit(1)
sys.exit(subprocess.run(cmd, cwd=cwd, env=env).returncode)
"#).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        f.file("Makefile", "all:\n\t@mkdir -p build\n\t@echo artifact > build/artifact\ncheck:\n\t@echo tests\ninstall:\n\t@mkdir -p \"$(DESTDIR)/bin\"\n\t@echo installed > \"$(DESTDIR)/bin/artifact\"\nclean:\n\t@rm -rf build\n");
        f
    }

    fn file(&self, name: &str, content: &str) {
        let path = self.project.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn inspection(&self) -> Value {
        json!([{"Id": ID, "State": {"Running": true}, "Mounts": [
            {"Type":"bind","Source":self.root.join("workspace"),"Destination":self.root.join("workspace"),"RW":true}
        ]}])
    }

    fn command(&self, engine: &str) -> Command {
        let mut path = vec![self.bin.clone()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
        cmd.current_dir(&self.project)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("CALLS", self.root.join("calls"))
            .env("INSPECTION", self.inspection().to_string())
            .env("CARGO_OUTPUT", self.project.join("target"))
            .env("HOME", &self.root)
            .args(["--environment", engine, "--container", "builder", "--json"]);
        cmd
    }

    fn image_command(&self, engine: &str) -> Command {
        let mut path = vec![self.bin.clone()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
        cmd.current_dir(&self.project)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("CALLS", self.root.join("calls"))
            .env("INSPECTION", self.inspection().to_string())
            .env("CARGO_OUTPUT", self.project.join("target"))
            .env("HOME", &self.root)
            .args(["--environment", engine, "--image", "localhost/build-image:1", "--json"]);
        cmd
    }

    fn run(&self, engine: &str, args: &[&str]) -> Output {
        self.command(engine).args(args).output().unwrap()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.root.join("calls"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn report(output: Output) -> RunReport {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn error(output: Output, phrase: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(doc["error"].as_str().unwrap().contains(phrase), "{doc}");
}

#[test]
fn both_engines_use_existing_container_preserve_stages_and_never_cache() {
    for engine in ["docker", "podman"] {
        let f = Fixture::new();
        // Native validation receipt must not survive the container build.
        let native = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&f.project)
            .args(["--environment", "native", "--json"])
            .output()
            .unwrap();
        assert!(report(native).succeeded());
        let cache_dir = f.project.join("build/.build-wrapper-cache");
        let receipt = fs::read_dir(&cache_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("state.json");
        assert!(receipt.is_file());
        for _ in 0..2 {
            let output = f.run(engine, &["--map-source", "--debug"]);
            let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(
                doc["debug"]
                    .as_str()
                    .unwrap()
                    .contains("Cache bypassed: container environment")
            );
            let report = report(output);
            assert!(report.succeeded());
            assert!(
                report
                    .stages
                    .iter()
                    .any(|stage| stage.stage == Stage::Build
                        && stage.status == StageStatus::Succeeded)
            );
            assert!(!receipt.exists());
        }
        assert!(report(f.run(engine, &["--map-source", "--test"])).succeeded());
        // Make's native staged installation stays in the shared build tree.
        assert!(report(f.run(engine, &["--map-source", "--install"])).succeeded());
        assert!(f.project.join("build/stage/bin/artifact").exists());
        assert!(report(f.run(engine, &["--map-source", "--clean"])).succeeded());
        assert!(!f.project.join("build").exists());
        let calls = f.calls();
        assert!(
            calls
                .iter()
                .any(|args| args.windows(2).any(|p| p[0] == "--user"))
        );
        assert!(
            calls
                .iter()
                .all(|args| args[0] == "container" || args[0] == "exec")
        );
    }
}

#[test]
fn invalid_mount_or_identity_fails_before_build_or_clean() {
    let f = Fixture::new();
    f.file("build/artifact", "keep");
    let mut stopped = f.inspection();
    stopped[0]["State"]["Running"] = false.into();
    error(
        f.command("docker")
            .env("INSPECTION", stopped.to_string())
            .output()
            .unwrap(),
        "not running",
    );
    let mut wrong = f.inspection();
    wrong[0]["Mounts"][0]["Destination"] = "/workspace".into();
    error(
        f.command("podman")
            .env("INSPECTION", wrong.to_string())
            .output()
            .unwrap(),
        "1:1 bind mount",
    );
    let mut read_only = f.inspection();
    read_only[0]["Mounts"][0]["RW"] = false.into();
    error(
        f.command("docker")
            .env("INSPECTION", read_only.to_string())
            .output()
            .unwrap(),
        "1:1 bind mount",
    );
    error(
        f.command("docker")
            .env("BAD_IDENTITY", "1")
            .output()
            .unwrap(),
        "same local filesystem",
    );
    error(
        f.command("podman")
            .env("BAD_OWNER", "1")
            .arg("--map-source")
            .output()
            .unwrap(),
        "ownership or mode differs",
    );
    let external = f.root.join("external");
    fs::create_dir(&external).unwrap();
    let mut direct = f.inspection();
    direct[0]["Mounts"].as_array_mut().unwrap().push(json!({
        "Type":"bind","Source":external,"Destination":external,"RW":true
    }));
    error(
        f.command("docker")
            .args([
                "--system",
                "cmake",
                "--target",
                external.to_str().unwrap(),
                "--clean",
            ])
            .env("INSPECTION", direct.to_string())
            .output()
            .unwrap(),
        "cannot remove a container mount",
    );
    error(
        f.command("docker")
            .args([
                "--system",
                "cmake",
                "--target",
                external.to_str().unwrap(),
                "--clean",
            ])
            .output()
            .unwrap(),
        "1:1 bind mount",
    );
    assert!(f.project.join("build/artifact").exists());
    assert!(external.is_dir());
    assert!(
        !f.calls()
            .iter()
            .any(|args| args.iter().any(|arg| arg == "make" || arg == "cmake"))
    );
}

#[test]
fn container_metadata_diagnostics_and_external_target_validation() {
    let f = Fixture::new();
    f.file("Cargo.toml", "[package]\nname='test'\nversion='0.1.0'\n");
    f.file("src/main.rs", "fn main() {}");
    let output = f.run("docker", &["--map-source"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let doc: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    let failure = doc.first_failure().unwrap();
    assert_eq!(failure.stage, Stage::Build);
    assert!(
        failure
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message == "container compiler failure")
    );
    let calls = f.calls();
    assert!(
        calls
            .iter()
            .any(|args| args.windows(2).any(|p| p == ["cargo", "metadata"]))
    );
    assert!(
        calls
            .iter()
            .any(|args| args.contains(&"--message-format=json".to_string()))
    );
    error(
        f.command("docker")
            .env("CARGO_OUTPUT", f.root.join("outside"))
            .output()
            .unwrap(),
        "1:1 bind mount",
    );
}

#[test]
fn custom_commands_keep_literal_args_environment_and_cwd_and_recursive_works() {
    let f = Fixture::new();
    f.file("nested/marker", "x");
    let cmd = json!({"build":{"program":"python3","args":["-c",
        "import os,sys; print(os.getcwd()); print(os.environ['FOO']); print(repr(sys.argv[1:]))",
        "a b","$HOME",";not a shell",""],"cwd":"nested","env":{"FOO":"a value"}}});
    f.file("commands.json", &cmd.to_string());
    let report = report(f.run("podman", &["--map-source", "--commands", "commands.json"]));
    let build = report
        .stages
        .iter()
        .find(|r| r.stage == Stage::Build)
        .unwrap();
    assert!(
        build
            .stdout
            .contains(f.project.join("nested").to_str().unwrap())
    );
    assert!(build.stdout.contains("a value"));
    assert!(
        build
            .stdout
            .contains("['a b', '$HOME', ';not a shell', '']")
    );
    let output = f.run("docker", &["--map-source", "--recursive"]);
    assert!(output.status.success(), "{output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["total"], 1);
    assert_eq!(doc["success"], true);
}

#[test]
fn invalid_container_options_are_rejected_without_engine_calls() {
    let f = Fixture::new();
    for args in [
        vec!["--environment", "docker"],
        vec![
            "--environment",
            "podman",
            "--container",
            "builder",
            "--pixi-env",
            "dev",
        ],
        vec!["--container", "builder"],
        vec!["--map-source"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&f.project)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }
    assert!(!f.root.join("calls").exists());
}

#[test]
fn image_lifecycle_and_extra_arguments() {
    for engine in ["docker", "podman"] {
        let f = Fixture::new();
        assert!(report(f.image_command(engine)
            .args(["-i,v", "/tmp:/tmp", "--i,env", "FOO=a b", "--i,network=none", "--i,read-only"])
            .output().unwrap()).succeeded());
        let calls = f.calls();
        assert_eq!(calls[0][0], "create");
        for arg in ["-v=/tmp:/tmp", "--env=FOO=a b", "--network=none", "--read-only"] {
            assert!(calls[0].iter().any(|a| a == arg), "{calls:?}");
        }
        assert_eq!(calls[1], ["start", "--", ID]);
        assert_eq!(calls.last().unwrap(), &["rm", "--force", "--volumes", "--", ID]);
        assert_eq!(calls.iter().filter(|a| a[0] == "create").count(), 1);
        assert!(f.project.join("build/artifact").exists());
    }
}

#[test]
fn image_is_removed_after_start_validation_and_build_failures() {
    for failure in ["FAIL_START", "BAD_OWNER", "FAIL_CREATE"] {
        let f = Fixture::new();
        let output = f.image_command("podman").env(failure, "1").output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let calls = f.calls();
        if failure == "FAIL_CREATE" {
            assert_eq!(calls.len(), 1);
        } else {
            assert_eq!(calls.last().unwrap(), &["rm", "--force", "--volumes", "--", ID]);
        }
        assert!(!f.project.join("build/artifact").exists());
    }
    let f = Fixture::new();
    f.file("Makefile", "all:\n\t@false\n");
    let output = f.image_command("docker").output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(f.calls().last().unwrap(), &["rm", "--force", "--volumes", "--", ID]);
}

#[test]
fn image_options_cannot_override_lifecycle_or_existing_container() {
    let f = Fixture::new();
    for args in [
        vec!["--container", "builder"],
        vec!["--i,pull", "always"],
        vec!["-i,u", "0:0"],
        vec!["--i,entrypoint=/bin/sh"],
        vec!["-i,uv", "value"],
    ] {
        let output = f.image_command("podman").args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }
    let output = f.command("docker").args(["-i,v", "/tmp:/tmp"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!f.root.join("calls").exists());
}

#[test]
fn image_cleanup_failure_is_reported_without_replacing_build_result() {
    for build_fails in [false, true] {
        let f = Fixture::new();
        if build_fails {
            f.file("Makefile", "all:\n\t@false\n");
        }
        let output = f.image_command("podman").env("FAIL_REMOVE", "1").output().unwrap();
        assert_eq!(output.status.code(), Some(if build_fails { 1 } else { 0 }), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        let debug = json["debug"].as_str().unwrap();
        assert!(debug.contains("cannot remove temporary container"), "{debug}");
        assert!(debug.contains(ID), "{debug}");
        assert!(debug.contains("simulated remove failure"), "{debug}");
        let report: RunReport = serde_json::from_value(json).unwrap();
        assert_eq!(report.succeeded(), !build_fails);
        assert_eq!(f.calls().last().unwrap(), &["rm", "--force", "--volumes", "--", ID]);
    }
    let f = Fixture::new();
    let output = f.image_command("podman")
        .env("FAIL_REMOVE", "1").env("FAIL_START", "1").output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["debug"].as_str().unwrap().contains("simulated remove failure"), "{json}");
}
