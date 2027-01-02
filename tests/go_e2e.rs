// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2027 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{BuildSystem, RunReport, Stage, StageStatus, diagnostics::DiagnosticLanguage};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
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
            "build-wrapper-go-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let project = root.join("project");
        fs::create_dir_all(&project).unwrap();
        let f = Self { root, project };
        f.file("go.mod", "module example.com/demo\n\ngo 1.21\n");
        f.file(
            "main.go",
            "package main\nfunc answer() int { return 42 }\nfunc main() { _ = answer() }\n",
        );
        f.file("main_test.go", "package main\nimport \"testing\"\nfunc TestAnswer(t *testing.T) { if answer() != 42 { t.Fatal(\"wrong\") } }\n");
        f
    }

    fn file(&self, name: &str, content: &str) {
        fs::write(self.project.join(name), content).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
        command
            .current_dir(&self.project)
            .args(["--json", "--environment", "native"])
            .env("GOENV", "off")
            .env("GOFLAGS", "")
            .env("GOWORK", "off")
            .env("GOTOOLCHAIN", "local")
            .env("GOPROXY", "off")
            .env("GOSUMDB", "off")
            .env("CGO_ENABLED", "0")
            .env("GOBIN", self.root.join("bin"))
            .env("GOCACHE", self.root.join("cache"))
            .env("GOMODCACHE", self.root.join("modules"));
        command
    }

    fn run(&self, args: &[&str], code: i32) -> RunReport {
        report(self.command().args(args).output().unwrap(), code)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn report(output: Output, code: i32) -> RunReport {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn go_native_profile_dispatch_and_clean_never_remove_source_tree() {
    let f = Fixture::new();
    assert_eq!(BuildSystem::detect(&f.project), Some(BuildSystem::Go));
    assert_eq!(BuildSystem::parse("golang"), Some(BuildSystem::Go));
    assert_eq!(
        BuildSystem::Go.default_target_dir(&f.project),
        PathBuf::from(".")
    );
    f.file("go", "#!/bin/sh\nprintf '%s\\n' \"$*\" >> calls\n");
    fs::set_permissions(f.project.join("go"), fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str], code| {
        report(
            f.command()
                .env("PATH", &f.project)
                .args(args)
                .output()
                .unwrap(),
            code,
        )
    };
    for _ in 0..2 {
        let r = run(&[], 0);
        assert!(r.succeeded());
        assert_eq!(
            r.stages
                .iter()
                .filter(|s| s.status == StageStatus::Succeeded)
                .count(),
            3
        );
    }
    let test = run(&["--test"], 0);
    assert_eq!(test.stages.len(), 1);
    assert_eq!(test.stages[0].stage, Stage::Test);
    let install = run(&["--install"], 0);
    assert_eq!(
        install
            .stages
            .iter()
            .find(|s| s.stage == Stage::Build)
            .unwrap()
            .status,
        StageStatus::Skipped
    );
    assert_eq!(install.stages.last().unwrap().stage, Stage::Install);
    assert!(run(&["--clean"], 0).succeeded());
    assert!(f.project.join("main.go").is_file());
    assert!(!f.project.join(".build-wrapper-cache").exists());
    for args in [["--target", "out"].as_slice(), ["--isolated"].as_slice()] {
        let output = f
            .command()
            .env("PATH", &f.project)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }
    assert_eq!(
        fs::read_to_string(f.project.join("calls"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "build ./...",
            "vet ./...",
            "test ./...",
            "build ./...",
            "vet ./...",
            "test ./...",
            "test ./...",
            "vet ./...",
            "test ./...",
            "install ./...",
            "clean ./..."
        ]
    );
}

#[test]
fn actual_go_build_vet_test_install_and_diagnostics() {
    if !Command::new("go").arg("version").output().is_ok_and(|o| {
        o.status.success() && String::from_utf8_lossy(&o.stdout).starts_with("go version go")
    }) {
        assert!(
            std::env::var_os("GO_E2E_REQUIRED").is_none(),
            "Go toolchain required"
        );
        eprintln!("SKIP actual Go: native Go toolchain unavailable");
        return;
    }
    let f = Fixture::new();
    assert!(f.run(&[], 0).succeeded());
    assert!(f.run(&["--test"], 0).succeeded());
    assert!(f.run(&["--install"], 0).succeeded());
    assert!(f.root.join("bin/demo").is_file());
    assert!(f.run(&["--clean"], 0).succeeded());
    assert!(f.project.join("main.go").is_file());
    assert!(f.root.join("cache").is_dir());

    f.file(
        "main.go",
        "package main\nfunc main() { missing() }\nfunc answer() int { return 42 }\n",
    );
    let r = f.run(&["--erroronly"], 1);
    let failed = r.first_failure().unwrap();
    assert_eq!(failed.stage, Stage::Build);
    let d = failed
        .diagnostics
        .iter()
        .find(|d| d.language == DiagnosticLanguage::Go && d.message.contains("undefined: missing"))
        .expect("Go compiler diagnostic");
    assert_eq!(
        d.file,
        Some(f.project.join("main.go").canonicalize().unwrap())
    );
    assert_eq!(d.line, Some(2));
    assert!(d.column.is_some());

    // Explicit native build JSON on recent Go toolchains uses the same report.
    let help = Command::new("go").args(["help", "build"]).output().unwrap();
    if String::from_utf8_lossy(&help.stdout).contains("-json") {
        f.file(
            "commands.json",
            r#"{"build":{"program":"go","args":["build","-json","./..."]}}"#,
        );
        let r = f.run(&["--commands", "commands.json", "--erroronly"], 1);
        assert!(
            r.first_failure()
                .unwrap()
                .diagnostics
                .iter()
                .any(|d| d.language == DiagnosticLanguage::Go
                    && d.message.contains("undefined: missing")
                    && d.line == Some(2))
        );
    } else {
        eprintln!("SKIP native build JSON: Go version does not support -json");
    }

    f.file("main.go", "package main\nimport \"fmt\"\nfunc main() { fmt.Printf(\"%d\", \"text\") }\nfunc answer() int { return 42 }\n");
    let r = f.run(&[], 1);
    assert_eq!(r.first_failure().unwrap().stage, Stage::Lint);
    assert!(
        r.first_failure()
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.language == DiagnosticLanguage::Go && d.line == Some(3))
    );
    f.file(
        "main.go",
        "package main\nfunc main() {}\nfunc answer() int { return 42 }\n",
    );
    f.file(
        "main_test.go",
        "package main\nimport \"testing\"\nfunc TestAnswer(t *testing.T) { missing() }\n",
    );
    let r = f.run(&["--test"], 1);
    assert_eq!(r.first_failure().unwrap().stage, Stage::Test);
    assert!(
        r.first_failure()
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.language == DiagnosticLanguage::Go && d.line == Some(3))
    );
}
