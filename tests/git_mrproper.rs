// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Witold Kaminski

#![cfg(unix)]

use build_wrapper::{RunReport, Stage, StageStatus};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "build-wrapper-mrproper-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn repository(dir: &Path) {
    fs::create_dir(dir).unwrap();
    git(dir, &["init", "-b", "main"]);
    fs::write(dir.join(".gitignore"), "ignored\n").unwrap();
    fs::write(dir.join("tracked"), "committed").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "initial"]);
}

fn dirty(dir: &Path) {
    fs::write(dir.join("tracked"), "staged").unwrap();
    git(dir, &["add", "tracked"]);
    fs::write(dir.join("tracked"), "unstaged").unwrap();
    fs::write(dir.join("ignored"), "ignored").unwrap();
    fs::write(dir.join("untracked"), "untracked").unwrap();
}

fn assert_clean(dir: &Path) {
    assert_eq!(
        fs::read_to_string(dir.join("tracked")).unwrap(),
        "committed"
    );
    assert!(!dir.join("ignored").exists());
    assert!(!dir.join("untracked").exists());
    assert!(git(dir, &["status", "--porcelain", "--ignored"]).is_empty());
}

fn tool(bin: &Path, name: &str, body: &str) {
    let path = bin.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn wrapper(dir: &Path, bin: Option<&Path>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_build-wrapper"));
    command
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args(["--mrproper", "--environment", "native", "--json"])
        .args(args);
    if let Some(bin) = bin {
        let mut path = vec![bin.to_owned()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        command.env("PATH", std::env::join_paths(path).unwrap());
    }
    command.output().unwrap()
}

fn report(output: Output, success: bool) -> RunReport {
    assert_eq!(
        output.status.code(),
        Some(if success { 0 } else { 1 }),
        "{output:?}"
    );
    let report: RunReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report.succeeded(), success);
    assert_eq!(report.stages.last().unwrap().stage, Stage::Mrproper);
    report
}

#[test]
fn mrproper_cleans_root_and_nested_submodules_restoring_recorded_commits() {
    let fixture = Fixture::new();
    let leaf = fixture.0.join("leaf");
    let child = fixture.0.join("child");
    let root = fixture.0.join("root");
    repository(&leaf);
    repository(&child);
    git(
        &child,
        &["submodule", "add", leaf.to_str().unwrap(), "nested leaf"],
    );
    git(&child, &["commit", "-am", "nested submodule"]);
    repository(&root);
    fs::write(root.join("conanfile.txt"), "[requires]\n").unwrap();
    git(
        &root,
        &["submodule", "add", child.to_str().unwrap(), "child module"],
    );
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "root submodule"]);
    git(&root, &["submodule", "update", "--init", "--recursive"]);
    let child_worktree = root.join("child module");
    let leaf_worktree = child_worktree.join("nested leaf");
    let expected_child = git(&child_worktree, &["rev-parse", "HEAD"]);
    let expected_leaf = git(&leaf_worktree, &["rev-parse", "HEAD"]);
    let expected_root = git(&root, &["rev-parse", "HEAD"]);

    // Local commits in submodules are not the superproject's pinned commit.
    fs::write(leaf_worktree.join("tracked"), "local commit").unwrap();
    git(&leaf_worktree, &["commit", "-am", "local commit"]);
    for dir in [&root, &child_worktree, &leaf_worktree] {
        dirty(dir);
    }
    let external = fixture.0.join("external build");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("artifact"), "build").unwrap();
    let r = report(
        wrapper(&root, None, &["--target", external.to_str().unwrap()]),
        true,
    );
    assert_eq!(r.stages[0].stage, Stage::Clean);
    assert!(!external.exists());
    for dir in [&root, &child_worktree, &leaf_worktree] {
        assert_clean(dir);
    }
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), expected_root);
    assert_eq!(git(&child_worktree, &["rev-parse", "HEAD"]), expected_child);
    assert_eq!(git(&leaf_worktree, &["rev-parse", "HEAD"]), expected_leaf);
    // Idempotent, including the recursive submodule reinitialization.
    report(wrapper(&root, None, &[]), true);
    assert_clean(&root);
}

#[test]
fn mrproper_all_build_profiles_clean_source_and_outputs() {
    for (marker, program, output, config) in [
        ("Cargo.toml", "cargo", "target", ""),
        ("CMakeLists.txt", "cmake", "build", "build/CMakeCache.txt"),
        (
            "meson.build",
            "meson",
            "build",
            "build/meson-private/coredata.dat",
        ),
        ("conanfile.py", "conan", "build", ""),
        ("Makefile", "make", "build", ""),
        ("Justfile", "just", "target", ""),
        ("pom.xml", "mvn", "target", ""),
        ("lakefile.lean", "lake", ".lake/build", ""),
        ("conf/local.conf", "bitbake", "tmp", ""),
    ] {
        let f = Fixture::new();
        let root = f.0.join("repo");
        let bin = f.0.join("bin");
        fs::create_dir(&bin).unwrap();
        repository(&root);
        let marker_path = root.join(marker);
        fs::create_dir_all(marker_path.parent().unwrap()).unwrap();
        fs::write(marker_path, "").unwrap();
        if program == "bitbake" {
            fs::write(root.join("conf/bblayers.conf"), "").unwrap();
        }
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "build marker"]);
        dirty(&root);
        fs::create_dir_all(root.join(output)).unwrap();
        fs::write(root.join(output).join("artifact"), "build").unwrap();
        if !config.is_empty() {
            let config = root.join(config);
            fs::create_dir_all(config.parent().unwrap()).unwrap();
            fs::write(config, "").unwrap();
        }
        if program == "cargo" {
            tool(
                &bin,
                "cargo",
                &format!(
                    r#"
case "$1" in
metadata) printf '{{"target_directory":"{}"}}\n';;
clean) test ! -e "$3";;
*) exit 99;;
esac"#,
                    root.join(output).display()
                ),
            );
        } else {
            // Backend-independent native clean commands must observe removal
            // first; configured CMake/Meson require their output directory.
            let body = if !config.is_empty() {
                format!("test -f '{config}'")
            } else {
                format!("test ! -e '{output}'")
            };
            tool(&bin, program, &body);
        }
        let r = report(wrapper(&root, Some(&bin), &[]), true);
        assert!(r.stages.iter().all(|s| s.status == StageStatus::Succeeded));
        assert!(!root.join(output).exists());
        assert_clean(&root);
        assert!(root.join(marker).exists());
    }
}

#[test]
fn backend_failure_does_not_prevent_explicit_source_cleanup() {
    let f = Fixture::new();
    let root = f.0.join("repo");
    let bin = f.0.join("bin");
    fs::create_dir(&bin).unwrap();
    repository(&root);
    fs::write(root.join("Makefile"), "all:\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "make"]);
    dirty(&root);
    tool(&bin, "make", "exit 17");
    let r = report(wrapper(&root, Some(&bin), &[]), false);
    assert_eq!(r.stages[0].stage, Stage::Clean);
    assert_eq!(r.stages[0].exit_code, Some(17));
    assert_eq!(r.stages[1].status, StageStatus::Succeeded);
    assert_clean(&root);
}

#[test]
fn no_backend_still_cleans_git_and_non_git_is_rejected() {
    let f = Fixture::new();
    let root = f.0.join("repo");
    repository(&root);
    dirty(&root);
    let r = report(wrapper(&root, None, &[]), true);
    assert_eq!(r.stages.len(), 1);
    assert_clean(&root);
    let output = wrapper(&f.0, None, &[]);
    assert_eq!(output.status.code(), Some(2));
    for option in [
        "--latest",
        "--clean",
        "--install",
        "--recursive",
        "--configure",
        "--update",
    ] {
        assert_eq!(wrapper(&root, None, &[option]).status.code(), Some(2));
    }
}

#[test]
fn invalid_explicit_output_does_not_reset_sources() {
    let f = Fixture::new();
    let root = f.0.join("repo");
    repository(&root);
    fs::write(root.join("conanfile.txt"), "").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "conan"]);
    dirty(&root);
    let output = wrapper(&root, None, &["--target", "."]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        fs::read_to_string(root.join("tracked")).unwrap(),
        "unstaged"
    );
    assert!(root.join("untracked").exists());
}
